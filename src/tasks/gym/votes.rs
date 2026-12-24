use chrono::Utc;
use poise::serenity_prelude::{self as serenity, ChannelId, Http, MessageId, ReactionType};
use rusqlite::Connection;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::time::{self, Duration};

use crate::core::vote::VOTE_EMOJIS;
use crate::db::Database;
use crate::db::gym::models::{DisputeStatus, LoaStatus, MessageRef, VoteKind, VoteRecord};
use crate::db::gym::queries;
use crate::util::mention::{join_comma, mention};
use crate::util::time::{format_datetime, format_utc_short_str, parse_datetime};
use crate::{Data, Error};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReactionChange {
    Added,
    Removed,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Tally {
    yes: usize,
    no: usize,
}

impl Tally {
    pub(crate) fn count(yes: &HashSet<u64>, no: &HashSet<u64>, voters: &[u64]) -> Self {
        let only = |a: &HashSet<u64>, b: &HashSet<u64>| {
            voters
                .iter()
                .filter(|v| a.contains(v) && !b.contains(v))
                .count()
        };
        Self {
            yes: only(yes, no),
            no: only(no, yes),
        }
    }

    fn is_decided(self, voters: usize) -> bool {
        self.yes * 2 > voters
            || self.no * 2 > voters
            || (voters > 0 && self.yes + self.no == voters)
    }
}

pub(crate) trait VoteIo {
    fn tally<'a>(
        &'a self,
        vote: &'a VoteRecord,
        voters: &'a [u64],
    ) -> Pin<Box<dyn Future<Output = Tally> + Send + 'a>>;
    fn announce<'a>(
        &'a self,
        vote: &'a VoteRecord,
        reply: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>>;
    fn remove_user_reaction<'a>(
        &'a self,
        message: MessageRef,
        user_id: u64,
        emoji: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>>;
}

pub(crate) struct HttpVoteIo<'a>(&'a Http);

impl<'a> HttpVoteIo<'a> {
    pub(crate) fn new(http: &'a Http) -> Self {
        Self(http)
    }
}

impl VoteIo for HttpVoteIo<'_> {
    fn tally<'a>(
        &'a self,
        vote: &'a VoteRecord,
        voters: &'a [u64],
    ) -> Pin<Box<dyn Future<Output = Tally> + Send + 'a>> {
        Box::pin(tally(self.0, vote, voters))
    }

    fn announce<'a>(
        &'a self,
        vote: &'a VoteRecord,
        reply: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
        Box::pin(send_reply(self.0, vote, reply))
    }

    fn remove_user_reaction<'a>(
        &'a self,
        message: MessageRef,
        user_id: u64,
        emoji: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
        let http = self.0;
        let emoji = emoji.to_string();
        Box::pin(async move {
            http.delete_reaction(
                ChannelId::new(message.channel_id),
                MessageId::new(message.message_id),
                serenity::UserId::new(user_id),
                &ReactionType::Unicode(emoji),
            )
            .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
pub(crate) struct FixedVoteIo {
    tally: Tally,
    announced: std::sync::Mutex<Vec<String>>,
}

#[cfg(test)]
impl FixedVoteIo {
    pub(crate) fn new(yes: usize, no: usize) -> Self {
        Self {
            tally: Tally { yes, no },
            announced: std::sync::Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn announced(&self) -> Vec<String> {
        self.announced.lock().unwrap().clone()
    }
}

#[cfg(test)]
impl VoteIo for FixedVoteIo {
    fn tally<'a>(
        &'a self,
        _vote: &'a VoteRecord,
        _voters: &'a [u64],
    ) -> Pin<Box<dyn Future<Output = Tally> + Send + 'a>> {
        let tally = self.tally;
        Box::pin(async move { tally })
    }

    fn announce<'a>(
        &'a self,
        _vote: &'a VoteRecord,
        reply: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
        Box::pin(async move {
            self.announced.lock().unwrap().push(reply);
            Ok(())
        })
    }

    fn remove_user_reaction<'a>(
        &'a self,
        _message: MessageRef,
        _user_id: u64,
        _emoji: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

fn should_remove_reaction(eligible: bool, change: ReactionChange) -> bool {
    !eligible && change == ReactionChange::Added
}

impl VoteRecord {
    fn voters(&self, conn: &Connection) -> rusqlite::Result<Vec<u64>> {
        let excluded = match &self.kind {
            VoteKind::Loa { user_id, .. } => vec![*user_id],
            VoteKind::Dispute { key } => queries::get_disputed_users(conn, key)?,
        };
        queries::get_eligible_voters(conn, self.guild_id, &excluded)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoaOutcome {
    AutoApproved,
    Approved,
    Denied,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DisputeOutcome {
    Removed,
    Kept { week_closed: bool },
}

pub(crate) fn resolve_vote(
    db: &Database,
    vote: &VoteRecord,
    tally: Tally,
) -> Result<Option<String>, Error> {
    let Tally { yes, no } = tally;
    let conn = db.conn();
    let tx = conn.unchecked_transaction()?;
    let (reply, status) = match &vote.kind {
        VoteKind::Loa {
            user_id,
            weeks,
            window,
        } => {
            let outcome = match (yes, no) {
                (0, 0) => LoaOutcome::AutoApproved,
                (y, n) if y > n => LoaOutcome::Approved,
                _ => LoaOutcome::Denied,
            };
            let status = if outcome == LoaOutcome::Denied {
                LoaStatus::Denied
            } else {
                LoaStatus::Approved
            };
            if !queries::resolve_loa(&tx, vote.id, status)? {
                return Ok(None);
            }
            let by = mention(*user_id);
            let reply = if outcome == LoaOutcome::Denied {
                format!(
                    "❌ **LOA Denied** ({yes} for, {no} against) — {by}'s leave request did not pass."
                )
            } else {
                let counts = if outcome == LoaOutcome::AutoApproved {
                    "no votes cast — auto-approved".to_string()
                } else {
                    format!("{yes} for, {no} against")
                };
                let start = window
                    .as_ref()
                    .map_or("?".to_string(), |w| format_utc_short_str(&w.start));
                let end = window
                    .as_ref()
                    .map_or("?".to_string(), |w| format_utc_short_str(&w.end));
                format!(
                    "✅ **LOA Approved** ({counts}) — {by}'s {weeks}-week leave is granted ({start} → {end}). Goal stats are paused until then."
                )
            };
            (reply, status.as_str())
        }
        VoteKind::Dispute { key } => {
            let week_open = queries::get_current_period(&tx, key.guild_id)?
                .is_some_and(|p| p.id == key.period_id);
            let outcome = if yes > no {
                if week_open {
                    DisputeOutcome::Removed
                } else {
                    DisputeOutcome::Kept { week_closed: true }
                }
            } else {
                DisputeOutcome::Kept { week_closed: false }
            };
            let status = if outcome == DisputeOutcome::Removed {
                DisputeStatus::Removed
            } else {
                DisputeStatus::Kept
            };
            if !queries::resolve_dispute(&tx, vote.id, status)? {
                return Ok(None);
            }
            let users = queries::get_disputed_users(&tx, key)?;
            if outcome == DisputeOutcome::Removed {
                queries::remove_disputed_logs(&tx, key)?;
            }
            let (title, verdict) = match outcome {
                DisputeOutcome::Removed => ("🗑️ **Workout Removed**", "no longer counts."),
                DisputeOutcome::Kept { week_closed: true } => (
                    "💪 **Workout Kept**",
                    "still counts because the week had already closed.",
                ),
                DisputeOutcome::Kept { week_closed: false } => {
                    ("💪 **Workout Kept**", "still counts.")
                }
            };
            let users = join_comma(&users);
            let reply = format!(
                "{title} ({yes} to remove, {no} to keep) — **{}** by {users} {verdict}",
                key.activity_type
            );
            (reply, status.as_str())
        }
    };
    tx.commit()?;
    let (id, guild) = (vote.id, vote.guild_id);
    match &vote.kind {
        VoteKind::Loa { user_id, .. } => tracing::info!(
            "LOA id={id} guild={guild} user={user_id} resolved={status} ({yes}✅ {no}❌)"
        ),
        VoteKind::Dispute { key } => tracing::info!(
            "Dispute id={id} guild={guild} activity_type={} logged_at={} resolved={status} ({yes}✅ {no}❌)",
            key.activity_type,
            key.logged_at
        ),
    }
    Ok(Some(reply))
}

pub async fn send_vote_message(
    ctx: &serenity::Context,
    channel_id: u64,
    content: String,
) -> Result<serenity::Message, serenity::Error> {
    ChannelId::new(channel_id)
        .send_message(ctx, serenity::CreateMessage::new().content(content))
        .await
}

pub async fn add_vote_reactions(
    ctx: &serenity::Context,
    message: &serenity::Message,
) -> Result<(), serenity::Error> {
    for emoji in VOTE_EMOJIS {
        message
            .react(ctx, ReactionType::Unicode(emoji.to_string()))
            .await?;
    }
    Ok(())
}

async fn fetch_reactors(http: &Http, message: MessageRef, emoji: &str) -> HashSet<u64> {
    const PAGE: u8 = 100;
    let reaction = ReactionType::Unicode(emoji.to_string());
    let channel = ChannelId::new(message.channel_id);
    let message_id = MessageId::new(message.message_id);
    let mut reactors = HashSet::new();
    let mut after = None;
    loop {
        let page = match http
            .get_reaction_users(channel, message_id, &reaction, PAGE, after)
            .await
        {
            Ok(page) => page,
            Err(e) => {
                let not_found = matches!(&e, serenity::Error::Http(err) if err.status_code().is_some_and(|s| s.as_u16() == 404));
                if !not_found {
                    tracing::warn!("Failed to read {emoji} reactions on {message_id}: {e}");
                }
                return reactors;
            }
        };
        reactors.extend(page.iter().map(|u| u.id.get()));
        if page.len() < PAGE as usize {
            return reactors;
        }
        after = page.last().map(|u| u.id.get());
    }
}

async fn tally(http: &Http, vote: &VoteRecord, voters: &[u64]) -> Tally {
    let Some(message_id) = vote.message_id else {
        return Tally::default();
    };
    let message = MessageRef {
        channel_id: vote.channel_id,
        message_id,
    };
    let yes = fetch_reactors(http, message, VOTE_EMOJIS[0]).await;
    let no = fetch_reactors(http, message, VOTE_EMOJIS[1]).await;
    Tally::count(&yes, &no, voters)
}

pub async fn handle_vote_reaction(
    ctx: &serenity::Context,
    data: &Data,
    reaction: &serenity::Reaction,
    change: ReactionChange,
) -> Result<(), Error> {
    let ReactionType::Unicode(emoji) = &reaction.emoji else {
        return Ok(());
    };
    let Some(user_id) = reaction.user_id else {
        return Ok(());
    };
    let bot_id = ctx.cache.current_user().id.get();
    let io = HttpVoteIo::new(&ctx.http);
    handle_vote_reaction_with(
        &data.db,
        bot_id,
        reaction.message_id.get(),
        user_id.get(),
        emoji,
        change,
        &io,
    )
    .await
}

pub(crate) async fn handle_vote_reaction_with(
    db: &Database,
    bot_id: u64,
    message_id: u64,
    user_id: u64,
    emoji: &str,
    change: ReactionChange,
    io: &impl VoteIo,
) -> Result<(), Error> {
    if !VOTE_EMOJIS.contains(&emoji) || user_id == bot_id {
        return Ok(());
    }
    let (vote, voters) = {
        let conn = db.conn();
        let Some(vote) = queries::get_pending_vote_by_message(&conn, message_id)? else {
            return Ok(());
        };
        let voters = vote.voters(&conn)?;
        (vote, voters)
    };
    let eligible = voters.contains(&user_id);
    if should_remove_reaction(eligible, change) {
        let message = MessageRef {
            channel_id: vote.channel_id,
            message_id,
        };
        let _ = io.remove_user_reaction(message, user_id, emoji).await;
    }
    if !eligible {
        return Ok(());
    }
    let tally = io.tally(&vote, &voters).await;
    if tally.is_decided(voters.len()) {
        announce_resolution(db, &vote, tally, io).await?;
    }
    Ok(())
}

pub async fn close_vote(http: &Http, db: &Database, vote: &VoteRecord) -> Result<(), Error> {
    close_vote_with(db, vote, &HttpVoteIo::new(http)).await
}

pub(crate) async fn close_vote_with(
    db: &Database,
    vote: &VoteRecord,
    io: &impl VoteIo,
) -> Result<(), Error> {
    let voters = vote.voters(&db.conn())?;
    let tally = io.tally(vote, &voters).await;
    announce_resolution(db, vote, tally, io).await
}

async fn announce_resolution(
    db: &Database,
    vote: &VoteRecord,
    tally: Tally,
    io: &impl VoteIo,
) -> Result<(), Error> {
    if let Some(text) = resolve_vote(db, vote, tally)? {
        io.announce(vote, text).await?;
    }
    Ok(())
}

async fn send_reply(http: &Http, vote: &VoteRecord, text: String) -> Result<(), Error> {
    ChannelId::new(vote.channel_id)
        .send_message(http, serenity::CreateMessage::new().content(text))
        .await?;
    Ok(())
}

pub(crate) async fn close_open_disputes(
    db: &Database,
    guild_id: u64,
    io: &impl VoteIo,
) -> Result<(), Error> {
    let disputes = queries::get_pending_disputes(&db.conn(), guild_id)?;
    close_all(db, disputes.into_iter(), io).await;
    Ok(())
}

async fn close_all(db: &Database, votes: impl Iterator<Item = VoteRecord>, io: &impl VoteIo) {
    for vote in votes {
        if let Err(e) = close_vote_with(db, &vote, io).await {
            tracing::error!("Failed to close vote {:?}: {}", vote, e);
        }
    }
}

pub fn start_vote_check_task(http: Arc<Http>, data: Arc<Data>) {
    tokio::spawn(async move {
        time::sleep(Duration::from_secs(90)).await;
        loop {
            if let Err(e) = close_expired_votes(&http, &data.db).await {
                tracing::error!("Vote check error: {}", e);
            }
            let next_end = queries::get_earliest_pending_vote_end(&data.db.conn())
                .and_then(|s| parse_datetime(&s).ok());
            let secs = next_end.map_or(3600, |end| {
                (end - Utc::now()).num_seconds().max(0) as u64 + 30
            });
            tracing::debug!("Next vote check in {}s", secs);
            time::sleep(Duration::from_secs(secs)).await;
        }
    });
}

async fn close_expired_votes(http: &Http, db: &Database) -> Result<(), Error> {
    let now = format_datetime(&Utc::now());
    let votes = queries::get_expired_pending_votes(&db.conn(), &now)?;
    close_all(db, votes.into_iter(), &HttpVoteIo::new(http)).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::gym::models::PostingKey;
    use crate::db::gym::queries as q;
    use crate::db::testing::{
        GUILD, VOTE_ENDS_AT, VoteFixture, WEEK, dispute_fixture, loa_fixture, open_dispute,
        open_leave_request, status,
    };

    fn set(ids: &[u64]) -> HashSet<u64> {
        ids.iter().copied().collect()
    }

    fn vote_key(vote: &VoteRecord) -> (bool, i64) {
        (matches!(&vote.kind, VoteKind::Dispute { .. }), vote.id)
    }

    fn draw(pick: &mut impl FnMut(usize) -> usize) -> HashSet<u64> {
        (1u64..=4).chain([99]).filter(|_| pick(2) == 0).collect()
    }

    fn on_leave(d: &Data, u: u64) -> bool {
        q::get_active_loa_for_user(&d.db.conn(), GUILD, u, WEEK.0)
            .unwrap()
            .is_some()
    }

    fn logs_for(d: &Data, k: &PostingKey) -> usize {
        q::get_disputed_users(&d.db.conn(), k).unwrap().len()
    }

    fn majority(y: usize, n: usize) -> bool {
        matches!((y, n), (1, 0) | (2, 0) | (2, 1) | (3, 0) | (3, 1) | (3, 2))
    }

    fn check_resolution(d: &Data, v: &VoteRecord, period: i64, t: Tally, r: &str) {
        let Tally { yes, no } = t;
        let has = |text: &str| r.contains(text);
        match &v.kind {
            VoteKind::Loa { user_id, .. } => {
                let approved = (yes, no) == (0, 0) || majority(yes, no);
                assert_eq!(has("LOA Approved"), approved, "{r}");
                assert_eq!(has("auto-approved"), (yes, no) == (0, 0), "{r}");
                assert_eq!(on_leave(d, *user_id), approved);
            }
            VoteKind::Dispute { key } => {
                let open = key.period_id == period;
                let removed = majority(yes, no) && open;
                assert_eq!(logs_for(d, key), usize::from(!removed), "{r}");
                assert_eq!(has("Workout Removed"), removed, "{r}");
                assert_eq!(
                    has("week had already closed"),
                    majority(yes, no) && !open,
                    "{r}"
                );
            }
        }
    }

    fn random_tally(d: &Data, v: &VoteRecord, p: &mut impl FnMut(usize) -> usize) -> Tally {
        let voters = v.voters(&d.db.conn()).unwrap();
        Tally::count(&draw(p), &draw(p), &voters)
    }

    fn expired(d: &Data, now: &str) -> Result<usize, Error> {
        Ok(q::get_expired_pending_votes(&d.db.conn(), now)?.len())
    }

    fn log_vote(d: &Data, p: i64, u: u64, at: &str, id: u64) -> Result<Option<VoteRecord>, Error> {
        let conn = d.db.conn();
        q::insert_log(&conn, GUILD, u, p, "push", at)?;
        let post = q::get_disputable_postings(&conn, GUILD)?
            .into_iter()
            .find(|p| p.key.logged_at == at);
        Ok(post.map(|post| open_dispute(&conn, &post, id)))
    }

    fn outcome_fixture(loa: bool) -> VoteFixture {
        if loa {
            loa_fixture(&[1, 2, 3], 1, 500)
        } else {
            dispute_fixture(&[1, 2, 3], &[1], 501)
        }
    }

    #[test]
    fn vote_tables() {
        for (yes, no, voters, counts, decided) in [
            (&[1u64, 9][..], &[2][..], &[1, 2, 3][..], (1, 1), false),
            (&[1, 2][..], &[2, 3][..], &[1, 2, 3][..], (1, 1), false),
            (&[1, 2][..], &[][..], &[1, 2, 3, 4][..], (2, 0), false),
            (&[1, 2, 3][..], &[][..], &[1, 2, 3, 4][..], (3, 0), true),
            (&[1, 2][..], &[3, 4][..], &[1, 2, 3, 4][..], (2, 2), true),
        ] {
            let tally = Tally::count(&set(yes), &set(no), voters);
            assert_eq!((tally.yes, tally.no), counts, "{yes:?} {no:?}");
            assert_eq!(tally.is_decided(voters.len()), decided, "{yes:?} {no:?}");
        }
        for (eligible, change, remove) in [
            (false, ReactionChange::Added, true),
            (false, ReactionChange::Removed, false),
            (true, ReactionChange::Added, false),
            (true, ReactionChange::Removed, false),
        ] {
            assert_eq!(should_remove_reaction(eligible, change), remove);
        }
        for (loa, expected) in [(true, &[1u64, 3, 4, 5][..]), (false, &[3, 4, 5][..])] {
            let fx = if loa {
                loa_fixture(&[1, 2, 3, 4, 5], 2, 500)
            } else {
                dispute_fixture(&[1, 2, 3, 4, 5], &[1, 2], 501)
            };
            assert_eq!(
                fx.vote.voters(&fx.data.db.conn()).unwrap(),
                expected,
                "loa={loa}"
            );
        }
        for (loa, yes, no, closed, active, phrase) in [
            (true, &[][..], &[][..], false, true, "auto-approved"),
            (true, &[2][..], &[3][..], false, false, "LOA Denied"),
            (true, &[2][..], &[][..], false, true, "LOA Approved"),
            (true, &[][..], &[2][..], false, false, "LOA Denied"),
            (false, &[2, 3][..], &[][..], false, true, "Workout Removed"),
            (false, &[2][..], &[3][..], false, false, "Workout Kept"),
            (false, &[][..], &[][..], false, false, "Workout Kept"),
            (false, &[2, 3][..], &[][..], true, false, "already closed"),
        ] {
            let f = outcome_fixture(loa);
            if closed {
                q::close_current_period(&f.data.db.conn(), GUILD).unwrap();
            }
            let voters = f.vote.voters(&f.data.db.conn()).unwrap();
            let tally = Tally::count(&set(yes), &set(no), &voters);
            let reply = resolve_vote(&f.data.db, &f.vote, tally).unwrap().unwrap();
            assert!(reply.contains(phrase), "{reply}");
            let table = ["gym_log_disputes", "gym_loa_requests"][usize::from(loa)];
            let expected = [["kept", "removed"], ["denied", "approved"]][usize::from(loa)]
                [usize::from(active)];
            assert_eq!(status(&f.data, table, f.vote.id), expected);
            let states = [logs_for(&f.data, &f.posting.key) == 0, on_leave(&f.data, 1)];
            assert_eq!(states[usize::from(loa)], active);
            assert!(resolve_vote(&f.data.db, &f.vote, tally).unwrap().is_none());
        }
        let f = outcome_fixture(false);
        open_leave_request(&f.data.db.conn(), 1, 502);
        for (now, count) in [
            ("2025-06-03T09:59:59Z", 0),
            (VOTE_ENDS_AT, 2),
            ("2025-06-03T10:00:01Z", 2),
        ] {
            assert_eq!(expired(&f.data, now).unwrap(), count);
        }
        q::resolve_dispute(&f.data.db.conn(), f.vote.id, DisputeStatus::Kept).unwrap();
        assert_eq!(status(&f.data, "gym_log_disputes", f.vote.id), "kept");
        assert!(
            q::get_pending_vote_by_message(&f.data.db.conn(), 501)
                .unwrap()
                .is_none()
        );
        assert_eq!(expired(&f.data, VOTE_ENDS_AT).unwrap(), 1);
    }

    #[test]
    fn randomized_vote_sequences_preserve_invariants() -> Result<(), Error> {
        let mut seed = 0x5EED_1234_ABCD_9876u64;
        let mut pick = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n.max(1)
        };
        for case in 0..80u64 {
            let f = dispute_fixture(&[1, 2, 3, 4], &[1], 10_000 + case * 100 + 99);
            let data = f.data;
            let mut period = f.period;
            let mut all = vec![f.vote];
            let mut done = HashSet::new();
            let mut week_end = WEEK.1.to_string();
            for step in 0..30u64 {
                match pick(6) {
                    0 | 1 => {
                        let at = format!("2025-06-02T10:00:{:02}Z", step + 1);
                        let user = 1 + pick(3) as u64;
                        all.extend(log_vote(
                            &data,
                            period,
                            user,
                            &at,
                            10_000 + case * 100 + step,
                        )?);
                    }
                    2 => {
                        let used = all
                            .iter()
                            .filter(|v| matches!(&v.kind, VoteKind::Loa { .. }))
                            .count();
                        if used < 4 {
                            let vote = open_leave_request(
                                &data.db.conn(),
                                1 + used as u64,
                                50_000 + case * 100 + step,
                            );
                            all.push(vote);
                        }
                    }
                    3 => {
                        assert_eq!(expired(&data, "2025-06-03T09:59:59Z")?, 0);
                        let due = q::get_expired_pending_votes(&data.db.conn(), VOTE_ENDS_AT)?;
                        assert_eq!(expired(&data, "2025-06-03T10:00:01Z")?, due.len());
                        for vote in due {
                            let tally = random_tally(&data, &vote, &mut pick);
                            let reply = resolve_vote(&data.db, &vote, tally)?.unwrap();
                            assert!(done.insert(vote_key(&vote)));
                            check_resolution(&data, &vote, period, tally, &reply);
                        }
                    }
                    4 if !all.is_empty() => {
                        let vote = all[pick(all.len())].clone();
                        let tally = random_tally(&data, &vote, &mut pick);
                        let reply = resolve_vote(&data.db, &vote, tally)?;
                        let fresh = done.insert(vote_key(&vote));
                        assert!(fresh || reply.is_none(), "double close");
                        if fresh && let Some(reply) = reply {
                            check_resolution(&data, &vote, period, tally, &reply);
                        }
                    }
                    5 => {
                        if pick(2) == 0 {
                            let pending = q::get_pending_disputes(&data.db.conn(), GUILD)?;
                            for vote in pending {
                                assert!(done.insert(vote_key(&vote)));
                                assert!(resolve_vote(&data.db, &vote, Tally::default())?.is_some());
                            }
                        }
                        let conn = data.db.conn();
                        q::close_current_period(&conn, GUILD)?;
                        let start = parse_datetime(&week_end).unwrap();
                        week_end = format_datetime(&(start + chrono::Duration::weeks(1)));
                        period =
                            q::insert_period(&conn, GUILD, &format_datetime(&start), &week_end)?;
                    }
                    _ => {}
                }
                let disputable = q::get_disputable_postings(&data.db.conn(), GUILD)?;
                for vote in &all {
                    if let VoteKind::Dispute { key } = &vote.kind {
                        let outcome = status(&data, "gym_log_disputes", vote.id);
                        let logs = logs_for(&data, key);
                        assert!(matches!(outcome.as_str(), "pending" | "kept" | "removed"));
                        assert_eq!(logs == 0, outcome == "removed", "{} {}", vote.id, outcome);
                        assert!(!disputable.iter().any(|p| p.key == *key));
                    }
                }
            }
        }
        Ok(())
    }
}

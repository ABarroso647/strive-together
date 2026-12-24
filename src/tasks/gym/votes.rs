use chrono::Utc;
use poise::serenity_prelude::{self as serenity, ChannelId, Http, MessageId, ReactionType};
use rusqlite::Connection;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::time::{self, Duration};

use crate::db::gym::models::{
    DisputeStatus, LoaStatus, MessageRef, VoteKind, VoteRecord, VoteTable,
};
use crate::db::gym::queries;
use crate::util::mention::{join_comma, mention};
use crate::util::time::{format_datetime, format_utc_short_str, parse_datetime};
use crate::{Data, Error};

pub const VOTE_HOURS: i64 = 24;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReactionChange {
    Added,
    Removed,
}
const VOTE_EMOJIS: [&str; 2] = ["✅", "❌"];

#[derive(Debug, Default, Clone, Copy)]
struct Tally {
    yes: usize,
    no: usize,
}

impl Tally {
    fn count(yes: &HashSet<u64>, no: &HashSet<u64>, voters: &[u64]) -> Self {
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

fn should_remove_reaction(eligible: bool, change: ReactionChange) -> bool {
    !eligible && change == ReactionChange::Added
}

impl VoteRecord {
    fn table(&self) -> VoteTable {
        match self.kind {
            VoteKind::Loa { .. } => VoteTable::Loa,
            VoteKind::Dispute { .. } => VoteTable::Dispute,
        }
    }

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

fn resolve_vote(data: &Data, vote: &VoteRecord, tally: Tally) -> Result<Option<String>, Error> {
    let Tally { yes, no } = tally;
    let conn = data.db.conn();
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
            let requester = mention(*user_id);
            let reply = match outcome {
                LoaOutcome::Denied => format!(
                    "❌ **LOA Denied** ({yes} for, {no} against) — {requester}'s leave request did not pass."
                ),
                outcome => {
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
                        "✅ **LOA Approved** ({counts}) — {requester}'s {weeks}-week leave is granted ({start} → {end}). Goal stats are paused until then."
                    )
                }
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
    let (kind, id, guild) = (vote.table().label(), vote.id, vote.guild_id);
    tracing::info!("{kind} id={id} guild={guild} resolved={status} ({yes}✅ {no}❌)");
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
    if !VOTE_EMOJIS.contains(&emoji.as_str()) || user_id == ctx.cache.current_user().id {
        return Ok(());
    }
    let (vote, voters) = {
        let conn = data.db.conn();
        let Some(vote) = queries::get_pending_vote_by_message(&conn, reaction.message_id.get())?
        else {
            return Ok(());
        };
        let voters = vote.voters(&conn)?;
        (vote, voters)
    };
    let eligible = voters.contains(&user_id.get());
    if should_remove_reaction(eligible, change) {
        let _ = reaction.delete(ctx).await;
    }
    if !eligible {
        return Ok(());
    }
    let tally = tally(&ctx.http, &vote, &voters).await;
    if tally.is_decided(voters.len()) {
        resolve(&ctx.http, data, &vote, tally).await?;
    }
    Ok(())
}

pub async fn close_vote(http: &Http, data: &Data, vote: &VoteRecord) -> Result<(), Error> {
    let voters = vote.voters(&data.db.conn())?;
    let tally = tally(http, vote, &voters).await;
    resolve(http, data, vote, tally).await
}

async fn resolve(http: &Http, data: &Data, vote: &VoteRecord, tally: Tally) -> Result<(), Error> {
    if let Some(text) = resolve_vote(data, vote, tally)? {
        ChannelId::new(vote.channel_id)
            .send_message(http, serenity::CreateMessage::new().content(text))
            .await?;
    }
    Ok(())
}

pub async fn close_open_disputes(http: &Http, data: &Data, guild_id: u64) -> Result<(), Error> {
    let disputes = queries::get_pending_disputes(&data.db.conn(), guild_id)?;
    close_all(http, data, disputes.into_iter()).await;
    Ok(())
}

async fn close_all(http: &Http, data: &Data, votes: impl Iterator<Item = VoteRecord>) {
    for vote in votes {
        if let Err(e) = close_vote(http, data, &vote).await {
            tracing::error!("Failed to close vote {:?}: {}", vote, e);
        }
    }
}

pub fn start_vote_check_task(http: Arc<Http>, data: Arc<Data>) {
    tokio::spawn(async move {
        time::sleep(Duration::from_secs(90)).await;
        loop {
            if let Err(e) = close_expired_votes(&http, &data).await {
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

async fn close_expired_votes(http: &Http, data: &Data) -> Result<(), Error> {
    let now = format_datetime(&Utc::now());
    let votes = queries::get_expired_pending_votes(&data.db.conn(), &now)?;
    close_all(http, data, votes.into_iter()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::gym::models::PostingKey;
    use crate::db::gym::queries as q;
    use crate::db::testing::{
        self, GUILD, LOGGED_AT, VOTE_ENDS_AT, WEEK, open_dispute, open_leave_request,
    };

    fn set(ids: &[u64]) -> HashSet<u64> {
        ids.iter().copied().collect()
    }

    fn data_with(count: u64) -> (Data, i64) {
        let (db, period) = testing::guild_with_users(count);
        (Data { db }, period)
    }

    fn on_leave(data: &Data, user: u64) -> bool {
        q::get_active_loa_for_user(&data.db.conn(), GUILD, user, WEEK.0)
            .unwrap()
            .is_some()
    }

    fn logs_for(data: &Data, key: &PostingKey) -> usize {
        q::get_disputed_users(&data.db.conn(), key).unwrap().len()
    }

    fn vote_key(vote: &VoteRecord) -> (&'static str, i64) {
        (vote.table().label(), vote.id)
    }

    fn majority(yes: usize, no: usize) -> bool {
        matches!(
            (yes, no),
            (1, 0) | (2, 0) | (2, 1) | (3, 0) | (3, 1) | (3, 2)
        )
    }

    fn expected_loa(yes: usize, no: usize) -> bool {
        matches!((yes, no), (0, 0)) || majority(yes, no)
    }

    fn loa_count(all: &[VoteRecord]) -> usize {
        all.iter()
            .filter(|v| matches!(&v.kind, VoteKind::Loa { .. }))
            .count()
    }

    fn draw(pick: &mut impl FnMut(usize) -> usize, ids: &[u64]) -> HashSet<u64> {
        ids.iter().copied().filter(|_| pick(2) == 0).collect()
    }

    fn random_tally(
        data: &Data,
        vote: &VoteRecord,
        pick: &mut impl FnMut(usize) -> usize,
    ) -> Tally {
        let ids = [1, 2, 3, 4, 99];
        let yes = draw(pick, &ids);
        let no = draw(pick, &ids);
        Tally::count(&yes, &no, &vote.voters(&data.db.conn()).unwrap())
    }

    fn check_resolution(data: &Data, vote: &VoteRecord, period: i64, tally: Tally, reply: &str) {
        let Tally { yes, no } = tally;
        match &vote.kind {
            VoteKind::Loa { user_id, .. } => {
                let approved = expected_loa(yes, no);
                assert!(reply.contains("LOA Approved") == approved, "{reply}");
                assert_eq!(
                    reply.contains("auto-approved"),
                    (yes, no) == (0, 0),
                    "{reply}"
                );
                assert_eq!(on_leave(data, *user_id), approved);
            }
            VoteKind::Dispute { key } => {
                let majority = majority(yes, no);
                let week_open = key.period_id == period;
                let removed = majority && week_open;
                assert_eq!(logs_for(data, key), usize::from(!removed), "{reply}");
                assert!(reply.contains("Workout Removed") == removed, "{reply}");
                assert_eq!(
                    reply.contains("week had already closed"),
                    majority && !week_open,
                    "{reply}"
                );
            }
        }
    }

    #[test]
    fn tally_counts_eligible_voters_and_closes_early() {
        let counted = Tally::count(&set(&[1, 9]), &set(&[2, 9]), &[1, 2, 3]);
        assert_eq!((counted.yes, counted.no), (1, 1));
        let both = Tally::count(&set(&[1, 2]), &set(&[2, 3]), &[1, 2, 3]);
        assert_eq!((both.yes, both.no), (1, 1));
        for (yes, no, decided) in [
            (&[1u64, 2][..], &[][..], false),
            (&[1, 2, 3][..], &[][..], true),
            (&[1, 2][..], &[3, 4][..], true),
        ] {
            let t = Tally::count(&set(yes), &set(no), &[1, 2, 3, 4]);
            assert_eq!(t.is_decided(4), decided, "{yes:?} {no:?}");
        }
    }

    #[test]
    fn should_remove_only_added_ineligible_reactions() {
        assert!(should_remove_reaction(false, ReactionChange::Added));
        assert!(!should_remove_reaction(false, ReactionChange::Removed));
        assert!(!should_remove_reaction(true, ReactionChange::Added));
        assert!(!should_remove_reaction(true, ReactionChange::Removed));
    }

    #[test]
    fn voters_exclude_requester_and_posted_users() {
        let (data, period) = data_with(5);
        let conn = data.db.conn();
        assert_eq!(
            open_leave_request(&conn, 2, 500).voters(&conn).unwrap(),
            [1, 3, 4, 5]
        );
        q::insert_log(&conn, GUILD, 1, period, "push", LOGGED_AT).unwrap();
        q::insert_log(&conn, GUILD, 2, period, "push", LOGGED_AT).unwrap();
        let posting = q::get_disputable_postings(&conn, GUILD).unwrap().remove(0);
        assert_eq!(
            open_dispute(&conn, &posting, 501).voters(&conn).unwrap(),
            [3, 4, 5]
        );
    }

    #[test]
    fn expiry_boundary_is_inclusive_and_excludes_resolved() {
        let (data, period) = data_with(3);
        let conn = data.db.conn();
        q::insert_log(&conn, GUILD, 1, period, "push", LOGGED_AT).unwrap();
        let posting = q::get_disputable_postings(&conn, GUILD).unwrap().remove(0);
        let dispute = open_dispute(&conn, &posting, 500);
        open_leave_request(&conn, 1, 501);
        let expired = |now: &str| q::get_expired_pending_votes(&conn, now).unwrap().len();
        assert_eq!(expired("2025-06-03T09:59:59Z"), 0);
        assert_eq!(expired(VOTE_ENDS_AT), 2);
        assert_eq!(expired("2025-06-03T10:00:01Z"), 2);
        q::resolve_dispute(&conn, dispute.id, DisputeStatus::Kept).unwrap();
        assert!(
            q::get_pending_vote_by_message(&conn, 500)
                .unwrap()
                .is_none()
        );
        assert_eq!(expired(VOTE_ENDS_AT), 1);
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
            let (data, mut period) = data_with(4);
            let (mut all, mut done): (Vec<VoteRecord>, HashSet<(&'static str, i64)>) =
                (Vec::new(), HashSet::new());
            let mut week_end = WEEK.1.to_string();
            for step in 0..30u64 {
                match pick(6) {
                    0 | 1 => {
                        let at = format!("2025-06-02T10:00:{step:02}Z");
                        let conn = data.db.conn();
                        q::insert_log(&conn, GUILD, 1 + pick(3) as u64, period, "push", &at)?;
                        if let Some(post) = q::get_disputable_postings(&conn, GUILD)?
                            .into_iter()
                            .find(|p| p.key.logged_at == at)
                        {
                            all.push(open_dispute(&conn, &post, 10_000 + case * 100 + step));
                        }
                    }
                    2 if loa_count(&all) < 4 => {
                        let user = 1 + loa_count(&all) as u64;
                        all.push(open_leave_request(
                            &data.db.conn(),
                            user,
                            50_000 + case * 100 + step,
                        ));
                    }
                    3 => {
                        let conn = data.db.conn();
                        assert_eq!(
                            q::get_expired_pending_votes(&conn, "2025-06-03T09:59:59Z")?.len(),
                            0
                        );
                        let due = q::get_expired_pending_votes(&conn, VOTE_ENDS_AT)?;
                        assert_eq!(
                            due.len(),
                            q::get_expired_pending_votes(&conn, "2025-06-03T10:00:01Z")?.len()
                        );
                        drop(conn);
                        for vote in due {
                            let tally = random_tally(&data, &vote, &mut pick);
                            let reply = resolve_vote(&data, &vote, tally)?.unwrap();
                            assert!(done.insert(vote_key(&vote)));
                            check_resolution(&data, &vote, period, tally, &reply);
                        }
                    }
                    4 if !all.is_empty() => {
                        let vote = all[pick(all.len())].clone();
                        let tally = random_tally(&data, &vote, &mut pick);
                        let reply = resolve_vote(&data, &vote, tally)?;
                        if !done.insert(vote_key(&vote)) {
                            assert!(reply.is_none(), "double close");
                        } else if let Some(reply) = reply {
                            check_resolution(&data, &vote, period, tally, &reply);
                        }
                    }
                    5 => {
                        if pick(2) == 0 {
                            let pending = q::get_pending_disputes(&data.db.conn(), GUILD)?;
                            for vote in pending {
                                assert!(done.insert(vote_key(&vote)));
                                assert!(resolve_vote(&data, &vote, Tally::default())?.is_some());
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
                        let status: String = data.db.conn().query_row(
                            "SELECT status FROM gym_log_disputes WHERE id = ?",
                            [vote.id],
                            |r| r.get(0),
                        )?;
                        let logs = logs_for(&data, key);
                        assert!(matches!(status.as_str(), "pending" | "kept" | "removed"));
                        assert_eq!(logs == 0, status == "removed", "{} {}", vote.id, status);
                        assert!(!disputable.iter().any(|p| p.key == *key));
                    }
                }
            }
        }
        Ok(())
    }
}

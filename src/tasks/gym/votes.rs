use chrono::Utc;
use poise::serenity_prelude::{self as serenity, ChannelId, Http, MessageId, ReactionType};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::time::{self, Duration};

use crate::db::gym::models::{DisputeStatus, LoaRequest, LoaStatus, LogDispute, MessageRef};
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

#[derive(Debug, Clone)]
pub enum Vote {
    Loa(LoaRequest),
    Dispute(LogDispute),
}

impl Vote {
    fn channel_and_message(&self) -> (u64, Option<u64>) {
        match self {
            Vote::Loa(l) => (l.vote_channel_id, l.vote_message_id),
            Vote::Dispute(d) => (d.vote_channel_id, d.vote_message_id),
        }
    }

    fn channel_id(&self) -> u64 {
        self.channel_and_message().0
    }

    fn vote_message(&self) -> Option<MessageRef> {
        let (channel_id, message_id) = self.channel_and_message();
        message_id.map(|message_id| MessageRef {
            channel_id,
            message_id,
        })
    }

    fn voters(&self, conn: &rusqlite::Connection) -> Result<Vec<u64>, rusqlite::Error> {
        let (guild_id, excluded) = match self {
            Vote::Loa(l) => (l.guild_id, vec![l.user_id]),
            Vote::Dispute(d) => (d.key.guild_id, queries::get_disputed_users(conn, d)?),
        };
        queries::get_eligible_voters(conn, guild_id, &excluded)
    }
}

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
                tracing::warn!(
                    "Failed to read {} reactions on {}: {}",
                    emoji,
                    message_id,
                    e
                );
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

async fn tally(http: &Http, vote: &Vote, voters: &[u64]) -> Tally {
    let Some(message) = vote.vote_message() else {
        return Tally::default();
    };
    let yes = fetch_reactors(http, message, VOTE_EMOJIS[0]).await;
    let no = fetch_reactors(http, message, VOTE_EMOJIS[1]).await;
    Tally::count(&yes, &no, voters)
}

fn pending_vote(conn: &rusqlite::Connection, message_id: u64) -> Result<Option<Vote>, Error> {
    if let Some(loa) = queries::get_loa_by_vote_message(conn, message_id)? {
        return Ok(Some(Vote::Loa(loa)));
    }
    Ok(queries::get_dispute_by_vote_message(conn, message_id)?.map(Vote::Dispute))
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
        let Some(vote) = pending_vote(&conn, reaction.message_id.get())? else {
            return Ok(());
        };
        let voters = vote.voters(&conn)?;
        (vote, voters)
    };

    if !voters.contains(&user_id.get()) {
        if change == ReactionChange::Added {
            let _ = reaction.delete(ctx).await;
        }
        return Ok(());
    }

    let tally = tally(&ctx.http, &vote, &voters).await;
    if tally.is_decided(voters.len()) {
        resolve(&ctx.http, data, &vote, tally).await?;
    }
    Ok(())
}

pub async fn close_vote(http: &Http, data: &Data, vote: &Vote) -> Result<(), Error> {
    let voters = vote.voters(&data.db.conn())?;
    let tally = tally(http, vote, &voters).await;
    resolve(http, data, vote, tally).await
}

async fn resolve(http: &Http, data: &Data, vote: &Vote, tally: Tally) -> Result<(), Error> {
    let announcement = match vote {
        Vote::Loa(loa) => resolve_loa(data, loa, tally)?,
        Vote::Dispute(dispute) => resolve_dispute(data, dispute, tally)?,
    };
    if let Some(text) = announcement {
        ChannelId::new(vote.channel_id())
            .send_message(http, serenity::CreateMessage::new().content(text))
            .await?;
    }
    Ok(())
}

fn resolve_loa(data: &Data, loa: &LoaRequest, tally: Tally) -> Result<Option<String>, Error> {
    let Tally { yes, no } = tally;
    let auto = yes == 0 && no == 0;
    let status = if auto || yes > no {
        LoaStatus::Approved
    } else {
        LoaStatus::Denied
    };
    if !queries::resolve_loa(&data.db.conn(), loa.id, status)? {
        return Ok(None);
    }
    let (id, user_id, status_str) = (loa.id, loa.user_id, status.as_str());
    tracing::info!("LOA {id} user={user_id} {status_str} ({yes}✅ {no}❌)");

    let requester = mention(user_id);
    if status == LoaStatus::Denied {
        return Ok(Some(format!(
            "❌ **LOA Denied** ({yes} for, {no} against) — {requester}'s leave request did not pass."
        )));
    }
    let counts = if auto {
        "no votes cast — auto-approved".to_string()
    } else {
        format!("{yes} for, {no} against")
    };
    let start = loa
        .window
        .as_ref()
        .map_or("?".to_string(), |w| format_utc_short_str(&w.start));
    let end = loa
        .window
        .as_ref()
        .map_or("?".to_string(), |w| format_utc_short_str(&w.end));
    Ok(Some(format!(
        "✅ **LOA Approved** ({counts}) — {requester}'s {}-week leave is granted ({start} → {end}). Goal stats are paused until then.",
        loa.weeks
    )))
}

#[derive(Clone, Copy)]
enum DisputeOutcome {
    Removed,
    Kept { week_closed: bool },
}

fn resolve_dispute(
    data: &Data,
    dispute: &LogDispute,
    tally: Tally,
) -> Result<Option<String>, Error> {
    let Tally { yes, no } = tally;
    let (users, outcome, status) = {
        let conn = data.db.conn();
        let tx = conn.unchecked_transaction()?;
        let week_open = queries::get_current_period(&tx, dispute.key.guild_id)?
            .is_some_and(|p| p.id == dispute.key.period_id);
        let removed = yes > no && week_open;
        let outcome = if removed {
            DisputeOutcome::Removed
        } else {
            DisputeOutcome::Kept {
                week_closed: yes > no,
            }
        };
        let status = if removed {
            DisputeStatus::Removed
        } else {
            DisputeStatus::Kept
        };
        if !queries::resolve_dispute(&tx, dispute.id, status)? {
            return Ok(None);
        }
        let users = queries::get_disputed_users(&tx, dispute)?;
        if removed {
            queries::remove_disputed_logs(&tx, dispute)?;
        }
        tx.commit()?;
        (users, outcome, status)
    };
    let (id, status_str) = (dispute.id, status.as_str());
    tracing::info!("Dispute {id} {status_str} ({yes}✅ {no}❌) users={users:?}");

    let (title, verdict) = match outcome {
        DisputeOutcome::Removed => ("🗑️ **Workout Removed**", "no longer counts."),
        DisputeOutcome::Kept { week_closed: true } => (
            "💪 **Workout Kept**",
            "still counts because the week had already closed.",
        ),
        DisputeOutcome::Kept { week_closed: false } => ("💪 **Workout Kept**", "still counts."),
    };
    Ok(Some(format!(
        "{title} ({yes} to remove, {no} to keep) — **{}** by {} {verdict}",
        dispute.key.activity_type,
        join_comma(&users)
    )))
}

pub async fn close_open_disputes(http: &Http, data: &Data, guild_id: u64) -> Result<(), Error> {
    let disputes = queries::get_pending_disputes(&data.db.conn(), guild_id)?;
    close_all(http, data, disputes.into_iter().map(Vote::Dispute)).await;
    Ok(())
}

async fn close_all(http: &Http, data: &Data, votes: impl Iterator<Item = Vote>) {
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
    let votes = {
        let conn = data.db.conn();
        let loas = queries::get_expired_pending_loas(&conn, &now)?;
        let disputes = queries::get_expired_pending_disputes(&conn, &now)?;
        loas.into_iter()
            .map(Vote::Loa)
            .chain(disputes.into_iter().map(Vote::Dispute))
    };
    close_all(http, data, votes).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::{self, GUILD, LOGGED_AT, VOTE_ENDS_AT, WEEK};
    use std::collections::HashSet;

    fn open_data(count: u64) -> (Data, i64) {
        let (db, period) = testing::guild_with_users(count);
        (Data { db }, period)
    }

    fn disputed_push(data: &Data, period: i64, users: &[u64]) -> LogDispute {
        let conn = data.db.conn();
        for user in users {
            queries::insert_log(&conn, GUILD, *user, period, "push", LOGGED_AT).unwrap();
        }
        let posting = queries::get_disputable_postings(&conn, GUILD)
            .unwrap()
            .remove(0);
        testing::open_dispute(&conn, &posting, 555)
    }

    fn logs_for(data: &Data, d: &LogDispute) -> usize {
        queries::get_disputed_users(&data.db.conn(), d)
            .unwrap()
            .len()
    }

    fn on_leave(data: &Data, user: u64) -> bool {
        queries::get_active_loa_for_user(&data.db.conn(), GUILD, user, WEEK.0)
            .unwrap()
            .is_some()
    }

    fn votes(yes: &[u64], no: &[u64], voters: &[u64]) -> Tally {
        let set = |ids: &[u64]| ids.iter().copied().collect();
        Tally::count(&set(yes), &set(no), voters)
    }

    #[test]
    fn voters_exclude_posted_users_and_the_loa_requester() {
        let (data, period) = open_data(5);
        let d = disputed_push(&data, period, &[1, 2]);
        assert_eq!(Vote::Dispute(d).voters(&data.db.conn()).unwrap(), [3, 4, 5]);
        let l = testing::open_leave_request(&data.db.conn(), 1, 556);
        assert_eq!(Vote::Loa(l).voters(&data.db.conn()).unwrap(), [2, 3, 4, 5]);
    }

    #[test]
    fn tally_closes_on_majority_full_turnout_or_split_and_ignores_double_votes() {
        let voters = [1, 2, 3, 4];
        let decided = |yes: &[u64], no: &[u64]| votes(yes, no, &voters).is_decided(4);
        assert!(!decided(&[1, 2], &[]) && !decided(&[5], &[]) && !decided(&[], &[1, 2]));
        assert!(decided(&[1, 2, 3], &[]) && decided(&[], &[1, 2, 3]));
        assert!(votes(&[2], &[3], &[2, 3]).is_decided(2));
        assert!(!votes(&[2, 3], &[3], &[2, 3]).is_decided(2));
    }

    #[test]
    fn randomized_vote_sequences_preserve_invariants() {
        let mut seed = 0x5EED_1234_ABCD_9876u64;
        let mut pick = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n.max(1)
        };
        for case in 0..80u64 {
            let (data, mut period) = open_data(4);
            let (mut disputes, mut loas) = (Vec::new(), Vec::new());
            let (mut done_d, mut done_l): (HashSet<i64>, HashSet<i64>) =
                (HashSet::new(), HashSet::new());
            let mut week_end = WEEK.1.to_string();
            for step in 0..30u64 {
                match pick(8) {
                    0 | 1 => {
                        let at = format!("2025-06-02T10:00:{step:02}Z");
                        let conn = data.db.conn();
                        queries::insert_log(&conn, GUILD, 1 + pick(3) as u64, period, "push", &at)
                            .unwrap();
                        let posting = queries::get_disputable_postings(&conn, GUILD)
                            .unwrap()
                            .into_iter()
                            .find(|p| p.key.logged_at == at);
                        if let Some(posting) = posting {
                            disputes.push(testing::open_dispute(
                                &conn,
                                &posting,
                                10_000 + case * 100 + step,
                            ));
                        }
                    }
                    2 => {
                        let (due_d, due_l) = {
                            let conn = data.db.conn();
                            (
                                queries::get_expired_pending_disputes(&conn, VOTE_ENDS_AT).unwrap(),
                                queries::get_expired_pending_loas(&conn, VOTE_ENDS_AT).unwrap(),
                            )
                        };
                        for d in due_d {
                            assert!(
                                done_d.insert(d.id)
                                    && resolve_dispute(&data, &d, Tally::default())
                                        .unwrap()
                                        .unwrap()
                                        .contains("still counts.")
                            );
                        }
                        for l in due_l {
                            let text = resolve_loa(&data, &l, Tally::default()).unwrap().unwrap();
                            assert!(
                                done_l.insert(l.id)
                                    && text.contains("auto-approved")
                                    && on_leave(&data, l.user_id)
                            );
                        }
                    }
                    3 if loas.len() < 4 => {
                        let conn = data.db.conn();
                        loas.push(testing::open_leave_request(
                            &conn,
                            loas.len() as u64 + 1,
                            50_000 + case * 100 + step,
                        ));
                    }
                    4 if !disputes.is_empty() => {
                        let d = disputes[pick(disputes.len())].clone();
                        let tally = votes(&[2, 3, 4][..pick(4)], &[1, 2, 3][..pick(3)], &[2, 3, 4]);
                        let text = resolve_dispute(&data, &d, tally).unwrap();
                        if !done_d.insert(d.id) {
                            assert!(text.is_none(), "dispute {} closed twice", d.id);
                        } else {
                            let text = text.expect("first close resolves");
                            let majority = tally.yes > tally.no;
                            let removed = majority && d.key.period_id == period;
                            assert_eq!(logs_for(&data, &d), usize::from(!removed));
                            assert_eq!(text.contains("Workout Removed"), removed, "{text}");
                            if majority && !removed {
                                assert!(text.contains("week had already closed"), "{text}");
                            }
                        }
                    }
                    5 if !loas.is_empty() => {
                        let l = loas[pick(loas.len())].clone();
                        let tally = votes(&[2, 3][..pick(3)], &[4][..pick(2)], &[2, 3, 4]);
                        let auto = tally.yes == 0 && tally.no == 0;
                        let approved = auto || tally.yes > tally.no;
                        let text = resolve_loa(&data, &l, tally).unwrap();
                        if !done_l.insert(l.id) {
                            assert!(text.is_none(), "LOA {} closed twice", l.id);
                        } else {
                            let text = text.expect("first close resolves");
                            assert_eq!(text.contains("LOA Approved"), approved, "{text}");
                            assert_eq!(text.contains("auto-approved"), auto, "{text}");
                            assert_eq!(on_leave(&data, l.user_id), approved);
                        }
                    }
                    6 => {
                        let pending =
                            queries::get_pending_disputes(&data.db.conn(), GUILD).unwrap();
                        for d in pending {
                            assert!(
                                done_d.insert(d.id)
                                    && resolve_dispute(&data, &d, Tally::default())
                                        .unwrap()
                                        .unwrap()
                                        .contains("still counts.")
                            );
                        }
                        let conn = data.db.conn();
                        queries::close_current_period(&conn, GUILD).unwrap();
                        let start = parse_datetime(&week_end).unwrap();
                        week_end = format_datetime(&(start + chrono::Duration::weeks(1)));
                        period = queries::insert_period(
                            &conn,
                            GUILD,
                            &format_datetime(&start),
                            &week_end,
                        )
                        .unwrap();
                    }
                    _ => {}
                }
                let (current, disputable) = {
                    let conn = data.db.conn();
                    (
                        queries::get_current_period(&conn, GUILD)
                            .unwrap()
                            .map(|p| p.id),
                        queries::get_disputable_postings(&conn, GUILD).unwrap(),
                    )
                };
                for d in &disputes {
                    let status: String = data
                        .db
                        .conn()
                        .query_row(
                            "SELECT status FROM gym_log_disputes WHERE id = ?",
                            [d.id],
                            |r| r.get(0),
                        )
                        .unwrap();
                    assert!(matches!(status.as_str(), "pending" | "kept" | "removed"));
                    assert_eq!(
                        logs_for(&data, d) == 0,
                        status == "removed",
                        "dispute {} {}",
                        d.id,
                        status
                    );
                    assert!(!disputable.iter().any(|p| p.key == d.key));
                    if status == "pending" {
                        assert_eq!(current, Some(d.key.period_id));
                    }
                }
            }
        }
    }
}

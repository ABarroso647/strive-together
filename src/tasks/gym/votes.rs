use chrono::Utc;
use poise::serenity_prelude::{self as serenity, ChannelId, Http, MessageId, ReactionType};
use std::collections::HashSet;
use std::sync::Arc;
use tokio::time;

use crate::db::gym::models::{LoaRequest, LogDispute};
use crate::db::gym::queries;
use crate::util::time::{format_datetime, format_utc_short, parse_datetime};
use crate::{Data, Error};

pub const VOTE_HOURS: i64 = 24;
const YES: &str = "✅";
const NO: &str = "❌";

#[derive(Debug, Clone)]
pub enum Vote {
    Loa(LoaRequest),
    Dispute(LogDispute),
}

impl Vote {
    fn message(&self) -> (ChannelId, Option<MessageId>) {
        let (channel, message) = match self {
            Vote::Loa(l) => (l.vote_channel_id, l.vote_message_id),
            Vote::Dispute(d) => (d.vote_channel_id, d.vote_message_id),
        };
        (ChannelId::new(channel), message.map(MessageId::new))
    }

    fn voters(&self, conn: &rusqlite::Connection) -> Result<Vec<u64>, rusqlite::Error> {
        let (guild_id, excluded) = match self {
            Vote::Loa(l) => (l.guild_id, vec![l.user_id]),
            Vote::Dispute(d) => (d.guild_id, queries::get_disputed_users(conn, d)?),
        };
        queries::get_eligible_voters(conn, guild_id, &excluded)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        Tally {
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

pub fn mention_all(user_ids: &[u64]) -> String {
    user_ids
        .iter()
        .map(|id| format!("<@{}>", id))
        .collect::<Vec<_>>()
        .join(", ")
}

pub async fn add_vote_reactions(
    ctx: &serenity::Context,
    message: &serenity::Message,
) -> Result<(), serenity::Error> {
    for emoji in [YES, NO] {
        message
            .react(ctx, ReactionType::Unicode(emoji.to_string()))
            .await?;
    }
    Ok(())
}

async fn fetch_reactors(
    http: &Http,
    channel: ChannelId,
    message: MessageId,
    emoji: &str,
) -> HashSet<u64> {
    const PAGE: u8 = 100;
    let emoji = ReactionType::Unicode(emoji.to_string());
    let mut reactors = HashSet::new();
    let mut after = None;
    loop {
        let page = match http
            .get_reaction_users(channel, message, &emoji, PAGE, after)
            .await
        {
            Ok(page) => page,
            Err(e) => {
                let not_found = matches!(
                    &e,
                    serenity::Error::Http(err)
                        if err.status_code().is_some_and(|s| s.as_u16() == 404)
                );
                if !not_found {
                    tracing::warn!(
                        "Failed to read reactions on message {} in channel {}: {} (treating as no votes)",
                        message,
                        channel,
                        e
                    );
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

async fn tally(http: &Http, vote: &Vote, voters: &[u64]) -> Tally {
    let (channel, Some(message)) = vote.message() else {
        return Tally { yes: 0, no: 0 };
    };
    let yes = fetch_reactors(http, channel, message, YES).await;
    let no = fetch_reactors(http, channel, message, NO).await;
    Tally::count(&yes, &no, voters)
}

pub async fn handle_vote_reaction(
    ctx: &serenity::Context,
    data: &Data,
    reaction: &serenity::Reaction,
    added: bool,
) -> Result<(), Error> {
    let ReactionType::Unicode(emoji) = &reaction.emoji else {
        return Ok(());
    };
    if emoji != YES && emoji != NO {
        return Ok(());
    }
    let Some(user_id) = reaction.user_id else {
        return Ok(());
    };
    if user_id == ctx.cache.current_user().id {
        return Ok(());
    }

    let (vote, voters) = {
        let conn = data.db.conn();
        let message_id = reaction.message_id.get();
        let vote = match queries::get_loa_by_vote_message(&conn, message_id)? {
            Some(loa) => Vote::Loa(loa),
            None => match queries::get_dispute_by_vote_message(&conn, message_id)? {
                Some(dispute) => Vote::Dispute(dispute),
                None => return Ok(()),
            },
        };
        let voters = vote.voters(&conn)?;
        (vote, voters)
    };

    if !voters.contains(&user_id.get()) {
        if added {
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
    let voters = {
        let conn = data.db.conn();
        vote.voters(&conn)?
    };
    let tally = tally(http, vote, &voters).await;
    resolve(http, data, vote, tally).await
}

async fn resolve(http: &Http, data: &Data, vote: &Vote, tally: Tally) -> Result<(), Error> {
    let announcement = match vote {
        Vote::Loa(loa) => resolve_loa(data, loa, tally)?,
        Vote::Dispute(dispute) => resolve_dispute(data, dispute, tally)?,
    };
    if let Some(text) = announcement {
        let (channel, _) = vote.message();
        channel
            .send_message(http, serenity::CreateMessage::new().content(text))
            .await?;
    }
    Ok(())
}

fn resolve_loa(data: &Data, loa: &LoaRequest, tally: Tally) -> Result<Option<String>, Error> {
    let Tally { yes, no } = tally;
    let no_votes_cast = yes == 0 && no == 0;
    let approved = yes > no || no_votes_cast;
    let status = if approved { "approved" } else { "denied" };

    if !queries::resolve_loa(&data.db.conn(), loa.id, status)? {
        return Ok(None);
    }
    tracing::info!(
        "LOA id={} guild={} user={} resolved={} ({}✅ {}❌)",
        loa.id,
        loa.guild_id,
        loa.user_id,
        status,
        yes,
        no
    );

    if !approved {
        return Ok(Some(format!(
            "❌ **LOA Denied** ({} for, {} against) — <@{}>'s leave request did not pass.",
            yes, no, loa.user_id
        )));
    }
    let votes = if no_votes_cast {
        "no votes cast — auto-approved".to_string()
    } else {
        format!("{} for, {} against", yes, no)
    };
    let date = |s: Option<&str>| {
        s.and_then(|s| parse_datetime(s).ok())
            .map(|dt| format_utc_short(&dt))
            .unwrap_or_else(|| "?".to_string())
    };
    let start = date(loa.loa_start.as_deref());
    let end = date(loa.loa_end.as_deref());
    Ok(Some(format!(
        "✅ **LOA Approved** ({}) — <@{}>'s {}-week leave is granted ({} → {}). Goal stats are paused until then.",
        votes, loa.user_id, loa.weeks, start, end
    )))
}

fn resolve_dispute(
    data: &Data,
    dispute: &LogDispute,
    tally: Tally,
) -> Result<Option<String>, Error> {
    let Tally { yes, no } = tally;

    let (users, removed, week_closed, status) = {
        let conn = data.db.conn();
        let tx = conn.unchecked_transaction()?;
        let week_is_open = queries::get_current_period(&tx, dispute.guild_id)?
            .is_some_and(|p| p.id == dispute.period_id);
        let yes_wins = yes > no;
        let removed = yes_wins && week_is_open;
        let week_closed = yes_wins && !week_is_open;
        let status = if removed { "removed" } else { "kept" };
        if !queries::resolve_dispute(&tx, dispute.id, status)? {
            return Ok(None);
        }
        let users = queries::get_disputed_users(&tx, dispute)?;
        if removed {
            queries::remove_disputed_logs(&tx, dispute)?;
        }
        tx.commit()?;
        (users, removed, week_closed, status)
    };
    tracing::info!(
        "Dispute id={} guild={} type={} users={:?} resolved={} ({}✅ {}❌)",
        dispute.id,
        dispute.guild_id,
        dispute.activity_type,
        users,
        status,
        yes,
        no
    );

    let mentions = mention_all(&users);
    Ok(Some(if removed {
        format!(
            "🗑️ **Workout Removed** ({} to remove, {} to keep) — **{}** by {} no longer counts.",
            yes, no, dispute.activity_type, mentions
        )
    } else if week_closed {
        format!(
            "💪 **Workout Kept** ({} to remove, {} to keep) — **{}** by {} still counts because the week had already closed.",
            yes, no, dispute.activity_type, mentions
        )
    } else {
        format!(
            "💪 **Workout Kept** ({} to remove, {} to keep) — **{}** by {} still counts.",
            yes, no, dispute.activity_type, mentions
        )
    }))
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
        time::sleep(time::Duration::from_secs(90)).await;

        loop {
            if let Err(e) = close_expired_votes(&http, &data).await {
                tracing::error!("Vote check error: {}", e);
            }

            let next_end = {
                let conn = data.db.conn();
                queries::get_earliest_pending_vote_end(&conn).and_then(|s| parse_datetime(&s).ok())
            };
            let secs = match next_end {
                None => 3600,
                Some(end) => (end - Utc::now()).num_seconds().max(0) as u64 + 30,
            };
            tracing::debug!("Next vote check in {}s", secs);
            time::sleep(time::Duration::from_secs(secs)).await;
        }
    });
}

async fn close_expired_votes(http: &Http, data: &Data) -> Result<(), Error> {
    let now = format_datetime(&Utc::now());
    let expired: Vec<Vote> = {
        let conn = data.db.conn();
        let loas = queries::get_expired_pending_loas(&conn, &now)?;
        let disputes = queries::get_expired_pending_disputes(&conn, &now)?;
        loas.into_iter()
            .map(Vote::Loa)
            .chain(disputes.into_iter().map(Vote::Dispute))
            .collect()
    };
    close_all(http, data, expired.into_iter()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    const GUILD: u64 = 1;
    const LOGGED_AT: &str = "2025-06-02T10:00:00Z";

    fn guild_with_users(users: &[u64]) -> (Data, i64) {
        let db = Database::new(":memory:").unwrap();
        db.init_schema().unwrap();
        let period = {
            let conn = db.conn();
            for user in users {
                queries::insert_user(&conn, GUILD, *user, 3).unwrap();
            }
            queries::insert_period(&conn, GUILD, "2025-06-01T12:00:00Z", "2025-06-08T12:00:00Z")
                .unwrap()
        };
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
        let id = queries::insert_dispute(&conn, GUILD, &posting, 5, "t", 99, "t").unwrap();
        queries::set_dispute_vote_message(&conn, id, 555).unwrap();
        queries::get_dispute_by_vote_message(&conn, 555)
            .unwrap()
            .unwrap()
    }

    fn count(data: &Data, period: i64, user: u64) -> i32 {
        queries::get_user_period_count(&data.db.conn(), period, user).unwrap()
    }

    fn votes(yes: &[u64], no: &[u64], voters: &[u64]) -> Tally {
        let set = |ids: &[u64]| ids.iter().copied().collect();
        Tally::count(&set(yes), &set(no), voters)
    }

    #[test]
    fn people_in_the_post_and_outsiders_cannot_swing_the_vote() {
        let (data, period) = guild_with_users(&[1, 2, 3, 4, 5]);
        let dispute = disputed_push(&data, period, &[1, 2]);
        let voters = Vote::Dispute(dispute.clone())
            .voters(&data.db.conn())
            .unwrap();

        let tally = votes(&[3, 4], &[1, 2, 777], &voters);
        assert!(tally.is_decided(voters.len()));
        resolve_dispute(&data, &dispute, tally).unwrap();
        assert_eq!(count(&data, period, 1), 0);
        assert_eq!(count(&data, period, 2), 0);
    }

    #[test]
    fn half_the_voters_is_not_enough_to_close_early() {
        let voters = [1, 2, 3, 4];
        assert!(!votes(&[1, 2], &[], &voters).is_decided(4));
        assert!(!votes(&[], &[1, 2], &voters).is_decided(4));
        assert!(votes(&[1, 2, 3], &[], &voters).is_decided(4));
        assert!(votes(&[], &[1, 2, 3], &voters).is_decided(4));
    }

    #[test]
    fn a_full_split_closes_early_and_keeps_the_workout() {
        let (data, period) = guild_with_users(&[1, 2, 3]);
        let dispute = disputed_push(&data, period, &[1]);
        let tally = votes(&[2], &[3], &[2, 3]);
        assert!(tally.is_decided(2));
        resolve_dispute(&data, &dispute, tally).unwrap();
        assert_eq!(count(&data, period, 1), 1);
    }

    #[test]
    fn reacting_both_ways_does_not_count_as_a_vote() {
        assert!(!votes(&[2, 3], &[3], &[2, 3]).is_decided(2));
    }

    #[test]
    fn nobody_voting_keeps_the_workout() {
        let (data, period) = guild_with_users(&[1, 2]);
        let dispute = disputed_push(&data, period, &[1]);
        resolve_dispute(&data, &dispute, votes(&[], &[], &[2])).unwrap();
        assert_eq!(count(&data, period, 1), 1);
    }

    #[test]
    fn a_vote_still_open_after_its_week_closed_cannot_remove_the_workout() {
        let (data, period) = guild_with_users(&[1, 2, 3]);
        let dispute = disputed_push(&data, period, &[1]);
        queries::close_current_period(&data.db.conn(), GUILD).unwrap();
        let text = resolve_dispute(&data, &dispute, votes(&[2, 3], &[], &[2, 3]))
            .unwrap()
            .unwrap();
        assert!(text.contains("the week had already closed"));
        assert_eq!(count(&data, period, 1), 1);
    }

    #[test]
    fn a_late_second_close_cannot_overturn_the_result() {
        let (data, period) = guild_with_users(&[1, 2, 3]);
        let dispute = disputed_push(&data, period, &[1]);
        resolve_dispute(&data, &dispute, votes(&[], &[2, 3], &[2, 3])).unwrap();

        let second = resolve_dispute(&data, &dispute, votes(&[2, 3], &[], &[2, 3])).unwrap();
        assert_eq!(second, None);
        assert_eq!(count(&data, period, 1), 1);
    }

    const WEEK: (&str, &str) = ("2025-06-01T12:00:00Z", "2025-06-08T12:00:00Z");

    fn leave_request(data: &Data, user: u64) -> LoaRequest {
        let conn = data.db.conn();
        let vote_ends = "2025-06-03T10:00:00Z";
        let id = queries::insert_loa_request(
            &conn, GUILD, user, LOGGED_AT, 1, 99, vote_ends, WEEK.0, WEEK.1,
        )
        .unwrap();
        queries::set_loa_vote_message(&conn, id, 556).unwrap();
        queries::get_loa_by_vote_message(&conn, 556)
            .unwrap()
            .unwrap()
    }

    fn is_on_leave(data: &Data, user: u64) -> bool {
        queries::get_active_loa_for_user(&data.db.conn(), GUILD, user, WEEK.0)
            .unwrap()
            .is_some()
    }

    #[test]
    fn a_leave_is_denied_despite_the_requester_and_outsiders_backing_it() {
        let (data, _) = guild_with_users(&[1, 2, 3, 4]);
        let loa = leave_request(&data, 1);
        let voters = Vote::Loa(loa.clone()).voters(&data.db.conn()).unwrap();

        let tally = votes(&[1, 777, 778], &[2, 3], &voters);
        assert!(tally.is_decided(voters.len()));
        resolve_loa(&data, &loa, tally).unwrap();
        assert!(!is_on_leave(&data, 1));
    }

    #[test]
    fn a_leave_with_more_yes_votes_pauses_that_week_only_for_the_requester() {
        let (data, _) = guild_with_users(&[1, 2, 3, 4]);
        let loa = leave_request(&data, 1);
        let text = resolve_loa(&data, &loa, votes(&[2, 3], &[4], &[2, 3, 4])).unwrap();
        assert!(text.unwrap().contains("LOA Approved"));
        assert!(is_on_leave(&data, 1));
        assert!(!is_on_leave(&data, 2));
    }

    #[test]
    fn a_tied_leave_is_denied_but_one_nobody_voted_on_is_approved() {
        let (data, _) = guild_with_users(&[1, 2, 3]);
        let tied = leave_request(&data, 1);
        resolve_loa(&data, &tied, votes(&[2], &[3], &[2, 3])).unwrap();
        assert!(!is_on_leave(&data, 1));

        let ignored = leave_request(&data, 2);
        resolve_loa(&data, &ignored, votes(&[], &[], &[1, 3])).unwrap();
        assert!(is_on_leave(&data, 2));
    }

    #[test]
    fn a_leave_vote_expires_after_its_deadline_and_then_stays_closed() {
        let (data, _) = guild_with_users(&[1, 2]);
        let loa = leave_request(&data, 1);
        let expired = |now: &str| {
            queries::get_expired_pending_loas(&data.db.conn(), now)
                .unwrap()
                .len()
        };
        assert_eq!(expired("2025-06-03T09:59:00Z"), 0);
        assert_eq!(expired("2025-06-03T10:00:00Z"), 1);

        resolve_loa(&data, &loa, votes(&[], &[2], &[2])).unwrap();
        assert_eq!(expired("2025-06-03T10:00:00Z"), 0);
        assert_eq!(
            resolve_loa(&data, &loa, votes(&[2], &[], &[2])).unwrap(),
            None
        );
        assert!(!is_on_leave(&data, 1));
    }
}

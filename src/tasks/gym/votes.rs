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
    fn is_decided(self, voters: usize) -> bool {
        self.yes * 2 > voters
            || self.no * 2 > voters
            || (voters > 0 && self.yes + self.no == voters)
    }
}

impl VoteRecord {
    fn voters(&self, conn: &Connection) -> rusqlite::Result<Vec<u64>> {
        let excluded = match &self.kind {
            VoteKind::Loa { user_id, .. } => vec![*user_id],
            VoteKind::Dispute { .. } => queries::get_disputed_users(conn, self)?,
        };
        queries::get_eligible_voters(conn, self.guild_id, &excluded)
    }
}

fn resolve_vote(data: &Data, vote: &VoteRecord, tally: Tally) -> Result<Option<String>, Error> {
    let Tally { yes, no } = tally;
    let conn = data.db.conn();
    let tx = conn.unchecked_transaction()?;
    let reply = match &vote.kind {
        VoteKind::Loa {
            user_id,
            weeks,
            window,
        } => {
            let auto = yes == 0 && no == 0;
            let approved = auto || yes > no;
            let status = if approved {
                LoaStatus::Approved
            } else {
                LoaStatus::Denied
            };
            if !queries::resolve_vote(&tx, VoteTable::Loa, vote.id, status.as_str())? {
                return Ok(None);
            }
            let requester = mention(*user_id);
            if approved {
                let counts = if auto {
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
            } else {
                format!(
                    "❌ **LOA Denied** ({yes} for, {no} against) — {requester}'s leave request did not pass."
                )
            }
        }
        VoteKind::Dispute { key } => {
            let week_open = queries::get_current_period(&tx, key.guild_id)?
                .is_some_and(|p| p.id == key.period_id);
            let majority = yes > no;
            let removed = majority && week_open;
            let status = if removed {
                DisputeStatus::Removed
            } else {
                DisputeStatus::Kept
            };
            if !queries::resolve_vote(&tx, VoteTable::Dispute, vote.id, status.as_str())? {
                return Ok(None);
            }
            let users = queries::get_disputed_users(&tx, vote)?;
            if removed {
                queries::remove_disputed_logs(&tx, vote)?;
            }
            let title = if removed {
                "🗑️ **Workout Removed**"
            } else {
                "💪 **Workout Kept**"
            };
            let verdict = if removed {
                "no longer counts."
            } else if majority && !week_open {
                "still counts because the week had already closed."
            } else {
                "still counts."
            };
            format!(
                "{title} ({yes} to remove, {no} to keep) — **{}** by {} {verdict}",
                key.activity_type,
                join_comma(&users)
            )
        }
    };
    tx.commit()?;
    Ok(Some(reply))
}

pub async fn post_vote_message(
    ctx: &serenity::Context,
    channel_id: u64,
    content: String,
) -> Result<serenity::Message, serenity::Error> {
    let message = ChannelId::new(channel_id)
        .send_message(ctx, serenity::CreateMessage::new().content(content))
        .await?;
    for emoji in VOTE_EMOJIS {
        message
            .react(ctx, ReactionType::Unicode(emoji.to_string()))
            .await?;
    }
    Ok(message)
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
    let count = |a: &HashSet<u64>, b: &HashSet<u64>| {
        voters
            .iter()
            .filter(|v| a.contains(v) && !b.contains(v))
            .count()
    };
    Tally {
        yes: count(&yes, &no),
        no: count(&no, &yes),
    }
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
    use crate::db::testing::{self, GUILD, VOTE_ENDS_AT, WEEK};
    use std::collections::HashSet;

    fn data_with(count: u64) -> (Data, i64) {
        let (db, period) = testing::guild_with_users(count);
        (Data { db }, period)
    }

    fn on_leave(data: &Data, user: u64) -> bool {
        queries::get_active_loa_for_user(&data.db.conn(), GUILD, user, WEEK.0)
            .unwrap()
            .is_some()
    }

    fn logs_for(data: &Data, vote: &VoteRecord) -> usize {
        queries::get_disputed_users(&data.db.conn(), vote)
            .unwrap()
            .len()
    }

    fn votes(yes: &[u64], no: &[u64], voters: &[u64]) -> Tally {
        let set = |ids: &[u64]| ids.iter().copied().collect::<HashSet<_>>();
        let (yes, no) = (set(yes), set(no));
        let count = |a: &HashSet<u64>, b: &HashSet<u64>| {
            voters
                .iter()
                .filter(|v| a.contains(v) && !b.contains(v))
                .count()
        };
        Tally {
            yes: count(&yes, &no),
            no: count(&no, &yes),
        }
    }

    fn vote_key(vote: &VoteRecord) -> (&'static str, i64) {
        (
            if matches!(&vote.kind, VoteKind::Loa { .. }) {
                "loa"
            } else {
                "dispute"
            },
            vote.id,
        )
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
                        queries::insert_log(&conn, GUILD, 1 + pick(3) as u64, period, "push", &at)?;
                        if let Some(post) = queries::get_disputable_postings(&conn, GUILD)?
                            .into_iter()
                            .find(|p| p.key.logged_at == at)
                        {
                            all.push(testing::open_dispute(
                                &conn,
                                &post,
                                10_000 + case * 100 + step,
                            ));
                        }
                    }
                    2 if all
                        .iter()
                        .filter(|v| matches!(&v.kind, VoteKind::Loa { .. }))
                        .count()
                        < 4 =>
                    {
                        let user = 1 + all
                            .iter()
                            .filter(|v| matches!(&v.kind, VoteKind::Loa { .. }))
                            .count() as u64;
                        all.push(testing::open_leave_request(
                            &data.db.conn(),
                            user,
                            50_000 + case * 100 + step,
                        ));
                    }
                    3 => {
                        let due =
                            queries::get_expired_pending_votes(&data.db.conn(), VOTE_ENDS_AT)?;
                        for vote in due {
                            assert!(done.insert(vote_key(&vote)));
                            let reply = resolve_vote(&data, &vote, Tally::default())?.unwrap();
                            if let VoteKind::Loa { user_id, .. } = &vote.kind {
                                assert!(
                                    reply.contains("auto-approved") && on_leave(&data, *user_id)
                                );
                            }
                        }
                    }
                    4 if !all.is_empty() => {
                        let vote = all[pick(all.len())].clone();
                        let tally = votes(&[2, 3, 4][..pick(4)], &[1, 2, 3][..pick(3)], &[2, 3, 4]);
                        let key = vote_key(&vote);
                        let reply = resolve_vote(&data, &vote, tally)?;
                        if !done.insert(key) {
                            assert!(reply.is_none(), "double close {key:?}");
                        } else if reply.is_some() {
                            match &vote.kind {
                                VoteKind::Dispute { key } => {
                                    let removed = tally.yes > tally.no && key.period_id == period;
                                    assert_eq!(logs_for(&data, &vote), usize::from(!removed));
                                }
                                VoteKind::Loa { user_id, .. } => {
                                    let approved =
                                        (tally.yes == 0 && tally.no == 0) || tally.yes > tally.no;
                                    assert_eq!(on_leave(&data, *user_id), approved);
                                }
                            }
                        }
                    }
                    5 => {
                        let pending = queries::get_pending_disputes(&data.db.conn(), GUILD)?;
                        for vote in pending {
                            assert!(
                                done.insert(vote_key(&vote))
                                    && resolve_vote(&data, &vote, Tally::default())?.is_some()
                            );
                        }
                        let conn = data.db.conn();
                        queries::close_current_period(&conn, GUILD)?;
                        let start = parse_datetime(&week_end).unwrap();
                        week_end = format_datetime(&(start + chrono::Duration::weeks(1)));
                        period = queries::insert_period(
                            &conn,
                            GUILD,
                            &format_datetime(&start),
                            &week_end,
                        )?;
                    }
                    _ => {}
                }
                let (current, disputable) = {
                    let conn = data.db.conn();
                    (
                        queries::get_current_period(&conn, GUILD)?.map(|p| p.id),
                        queries::get_disputable_postings(&conn, GUILD)?,
                    )
                };
                for vote in &all {
                    let VoteKind::Dispute { key } = &vote.kind else {
                        continue;
                    };
                    let status: String = data.db.conn().query_row(
                        "SELECT status FROM gym_log_disputes WHERE id = ?",
                        [vote.id],
                        |r| r.get(0),
                    )?;
                    let logs = logs_for(&data, vote);
                    assert!(matches!(status.as_str(), "pending" | "kept" | "removed"));
                    assert_eq!(logs == 0, status == "removed", "{} {}", vote.id, status);
                    assert!(!disputable.iter().any(|p| p.key == *key));
                    if status == "pending" {
                        assert_eq!(current, Some(key.period_id));
                    }
                }
            }
        }
        Ok(())
    }
}

// Gym tracker weekly check background task
use chrono::Utc;
use poise::serenity_prelude::{ChannelId, Http};
use rusqlite::Connection;
use std::sync::Arc;
use tokio::time::Duration;

use crate::core::rollover::{self, NextPeriod};
use crate::core::{People, Post};
use crate::db::gym::models::GuildConfig;
use crate::db::gym::queries;
use crate::tasks::gym::votes::VoteIo;
use crate::util::discord::{fetch_people, send_post};
use crate::util::time::parse_datetime;
use crate::{Data, Error};

/// Find the earliest current period end_time across all started guilds.
fn next_rollover_time(conn: &Connection) -> Option<chrono::DateTime<Utc>> {
    let result: rusqlite::Result<Option<String>> = conn.query_row(
        "SELECT MIN(p.end_time) FROM gym_periods p
         JOIN gym_guild_config c ON p.guild_id = c.guild_id
         WHERE c.started = 1 AND p.is_current = 1",
        [],
        |row| row.get(0),
    );
    result.ok().flatten().and_then(|s| parse_datetime(&s).ok())
}

/// Exponential backoff after `failures` consecutive failed rollovers: 1s, 2s, 4s, … capped at 1h.
fn rollover_retry_delay(failures: u32) -> Duration {
    const BASE_SECS: u64 = 1;
    const FACTOR: u64 = 2;
    const MAX_SECS: u64 = 3600;
    let secs = FACTOR
        .checked_pow(failures.saturating_sub(1))
        .and_then(|m| m.checked_mul(BASE_SECS))
        .map_or(MAX_SECS, |s| s.min(MAX_SECS));
    Duration::from_secs(secs)
}

/// Start the background task that handles gym period rollovers.
/// On each iteration it:
///   1. Processes any overdue rollovers immediately.
///   2. Reads the next period end_time from DB and sleeps until then.
/// On restart the DB already has the stored end_time so the sleep recalculates correctly.
/// Failed rollovers are retried with exponential backoff.
pub fn start_weekly_check_task(http: Arc<Http>, data: Arc<Data>) {
    tokio::spawn(async move {
        // Brief startup delay
        tokio::time::sleep(Duration::from_secs(30)).await;

        let mut failures: u32 = 0;
        loop {
            // Process any overdue rollovers first
            if let Err(e) = check_and_rollover_periods(&http, &data).await {
                failures += 1;
                let delay = rollover_retry_delay(failures);
                tracing::error!(
                    "Error in gym weekly check task: {} (attempt {}, retrying in {}s)",
                    e,
                    failures,
                    delay.as_secs()
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            failures = 0;

            // Read next rollover time from DB
            let next = {
                let conn = data.db.conn();
                next_rollover_time(&conn)
            };

            match next {
                None => {
                    // No active guilds — check again in an hour
                    tracing::debug!("No active gym guilds; sleeping 1h");
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
                Some(end_time) => {
                    let now = Utc::now();
                    if end_time > now {
                        let secs = (end_time - now).num_seconds().max(0) as u64;
                        tracing::info!(
                            "Next gym rollover at {} (in {}m {}s)",
                            end_time.format("%Y-%m-%d %H:%M UTC"),
                            secs / 60,
                            secs % 60,
                        );
                        // Sleep until 30 seconds after the rollover time as a small buffer
                        tokio::time::sleep(Duration::from_secs(secs + 30)).await;
                    }
                    // If overdue: loop immediately to process
                }
            }
        }
    });
}

async fn check_and_rollover_periods(http: &Http, data: &Data) -> Result<(), Error> {
    tracing::debug!("Gym weekly check task running...");

    let now = Utc::now();

    let guilds_to_process = {
        let conn = data.db.conn();
        rollover::due(&conn, now)?
    };

    let mut failed = 0;
    for (guild_config, period) in guilds_to_process {
        tracing::info!(
            "Rolling over gym period for guild {} (period {})",
            guild_config.guild_id,
            period.id
        );
        let result = post_period_rollover(http, data, &guild_config, &period).await;
        if let Err(e) = result {
            tracing::error!(
                "Error rolling over gym period for guild {}: {}",
                guild_config.guild_id,
                e
            );
            failed += 1;
        }
    }

    if failed > 0 {
        return Err(format!("{} guild rollover(s) failed", failed).into());
    }
    Ok(())
}

/// Fetches people, runs a normal period rollover, and posts its results to the guild's channel.
pub async fn post_period_rollover(
    http: &Http,
    data: &Data,
    config: &GuildConfig,
    period: &crate::db::gym::models::Period,
) -> Result<(), Error> {
    post_rollover(http, data, config, |people, now| {
        rollover::rollover_period(&data.db, config, period, people, now, NextPeriod::default())
    })
    .await
}

/// Closes open disputes, runs a core rollover with the guild's display names, and posts its results
/// to the guild's channel.
pub async fn post_rollover(
    http: &Http,
    data: &Data,
    guild_config: &GuildConfig,
    rollover: impl FnOnce(&People, chrono::DateTime<Utc>) -> Result<Vec<Post>, Error>,
) -> Result<(), Error> {
    let io = super::votes::HttpVoteIo::new(http);
    post_rollover_with(http, data, guild_config, rollover, &io).await
}

async fn post_rollover_with(
    http: &Http,
    data: &Data,
    guild_config: &GuildConfig,
    rollover: impl FnOnce(&People, chrono::DateTime<Utc>) -> Result<Vec<Post>, Error>,
    io: &impl VoteIo,
) -> Result<(), Error> {
    let guild_id = guild_config.guild_id;

    super::votes::close_open_disputes(&data.db, guild_id, io).await?;

    let user_ids = {
        let conn = data.db.conn();
        queries::get_known_users(&conn, guild_id)?
    };
    let people = fetch_people(http, guild_id, &user_ids).await;

    let posts = rollover(&people, chrono::Utc::now())?;

    let channel = ChannelId::new(guild_config.channel_id);
    for post in posts {
        send_post(http, channel, post).await?;
    }

    tracing::info!(
        "Successfully rolled over gym period for guild {}",
        guild_config.guild_id
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::gym::queries as q;
    use crate::db::testing::{GUILD, dispute_fixture, status};
    use crate::tasks::gym::votes::FixedVoteIo;

    #[tokio::test]
    async fn post_rollover_closes_pending_disputes() {
        for (yes, no, removed) in [(2, 0, true), (1, 1, false)] {
            let fx = dispute_fixture(&[1, 2, 3], &[1], 555);
            let config = {
                let conn = fx.data.db.conn();
                q::get_guild_config(&conn, GUILD).unwrap().unwrap()
            };
            let io = FixedVoteIo::new(yes, no);
            post_rollover_with(
                &Http::new("t"),
                &fx.data,
                &config,
                |_, _| Ok(Vec::new()),
                &io,
            )
            .await
            .unwrap();
            let conn = fx.data.db.conn();
            assert!(q::get_pending_disputes(&conn, GUILD).unwrap().is_empty());
            let left = q::get_disputed_users(&conn, &fx.posting.key).unwrap().len();
            assert_eq!(left, usize::from(!removed), "yes={yes} no={no}");
            drop(conn);
            assert_eq!(
                status(&fx.data, "gym_log_disputes", fx.vote.id),
                if removed { "removed" } else { "kept" }
            );
            let sent = io.announced();
            let phrase = if removed {
                "Workout Removed"
            } else {
                "Workout Kept"
            };
            assert!(sent.iter().any(|reply| reply.contains(phrase)), "{sent:?}");
        }
    }
}

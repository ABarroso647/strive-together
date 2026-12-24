// Gym tracker weekly check background task
use chrono::Utc;
use poise::serenity_prelude::{self as serenity, ChannelId, Http};
use rusqlite::Connection;
use std::sync::Arc;
use tokio::time::Duration;

use crate::Data;
use crate::db::gym::models::{GuildConfig, Period};
use crate::db::gym::queries;
use crate::tasks::gym::votes::VoteIo;
use crate::util::time::{
    get_period_end_time, get_period_start_time, parse_datetime, short_date_str,
};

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

async fn check_and_rollover_periods(
    http: &Http,
    data: &Data,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    tracing::debug!("Gym weekly check task running...");

    let now = Utc::now();

    let guilds_to_process: Vec<_> = {
        let conn = data.db.conn();
        let guilds = queries::get_started_guilds(&conn)?;
        let mut to_process = Vec::new();

        for guild in guilds {
            if let Some(period) = queries::get_current_period(&conn, guild.guild_id)? {
                if let Ok(end_time) = parse_datetime(&period.end_time) {
                    if now >= end_time {
                        to_process.push((guild, period));
                    }
                }
            }
        }
        to_process
    };

    let mut failed = 0;
    for (guild_config, period) in guilds_to_process {
        tracing::info!(
            "Rolling over gym period for guild {} (period {})",
            guild_config.guild_id,
            period.id
        );
        if let Err(e) = rollover_period(http, data, &guild_config, &period, None, None).await {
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

pub(crate) async fn settle_period(
    io: &impl VoteIo,
    data: &Data,
    guild_config: &GuildConfig,
    period: &Period,
    new_period_start: Option<chrono::DateTime<Utc>>,
    new_period_season_override: Option<Option<i64>>,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let guild_id = guild_config.guild_id;

    super::votes::close_open_disputes(data, guild_id, io).await?;

    // Gather per-user results
    let users_data = {
        let conn = data.db.conn();
        let user_ids = queries::get_users(&conn, guild_id)?;
        let mut users_data = Vec::new();
        for user_id in user_ids {
            let total = queries::get_user_period_count(&conn, period.id, user_id)?;
            let type_counts = queries::get_user_period_type_counts(&conn, period.id, user_id)?;
            let goal_met = queries::evaluate_goal_met(&conn, guild_id, user_id, period.id)?;
            users_data.push((user_id, total, goal_met, type_counts));
        }
        users_data
    };

    // Save results and create next period
    {
        let conn = data.db.conn();

        for (user_id, total, goal_met, type_counts) in &users_data {
            // Check if user has an active LOA covering this period
            let on_loa =
                queries::get_active_loa_for_user(&conn, guild_id, *user_id, &period.start_time)?
                    .is_some();

            queries::insert_period_result(
                &conn,
                period.id,
                *user_id,
                *total,
                if on_loa { false } else { *goal_met },
                on_loa,
            )?;
            for (activity_type, count) in type_counts {
                queries::insert_period_type_count(
                    &conn,
                    period.id,
                    *user_id,
                    activity_type,
                    *count,
                )?;
            }
            // LOA: count still accumulates, but goal stats are frozen
            let achieved_delta = if !on_loa && *goal_met { 1 } else { 0 };
            let missed_delta = if !on_loa && !*goal_met { 1 } else { 0 };
            queries::update_user_totals(
                &conn,
                guild_id,
                *user_id,
                *total,
                achieved_delta,
                missed_delta,
            )?;
            for (activity_type, count) in type_counts {
                queries::increment_user_type_total(
                    &conn,
                    guild_id,
                    *user_id,
                    activity_type,
                    *count,
                )?;
            }
        }

        queries::close_current_period(&conn, guild_id)?;

        // Calculate next period bounds
        let end = get_period_end_time(guild_config.rollover_hour);
        let start = new_period_start.unwrap_or_else(|| get_period_start_time(&end));
        let start_str = crate::util::time::format_datetime(&start);
        let end_str = crate::util::time::format_datetime(&end);
        let new_period_id = queries::insert_period(&conn, guild_id, &start_str, &end_str)?;

        match new_period_season_override {
            None => {
                // Auto: assign to current season (normal weekly rollover)
                if let Some(season) = queries::get_current_season(&conn, guild_id)? {
                    queries::set_period_season(&conn, new_period_id, season.id)?;
                }
            }
            Some(None) => {
                // Deliberately unassigned — caller will assign after changing season state
            }
            Some(Some(season_id)) => {
                queries::set_period_season(&conn, new_period_id, season_id)?;
            }
        }
    }

    Ok(users_data
        .iter()
        .map(|(user_id, _, _, _)| format!("<@{user_id}>"))
        .collect::<Vec<_>>()
        .join(" "))
}

/// Roll over a period: archive results, post images, create the next period.
///
/// `new_period_start`: override the start of the next period (e.g. `Utc::now()` when
///   ending a season mid-week to get an extra-long next period). `None` uses the standard
///   7-days-before-end calculation.
///
/// `new_period_season_override`: `None` = auto-assign to current season (normal weekly
///   rollover), `Some(None)` = leave the new period unassigned (caller will assign it),
///   `Some(Some(id))` = assign to a specific season.
pub async fn rollover_period(
    http: &Http,
    data: &Data,
    guild_config: &GuildConfig,
    period: &Period,
    new_period_start: Option<chrono::DateTime<Utc>>,
    new_period_season_override: Option<Option<i64>>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let guild_id = guild_config.guild_id;
    let io = super::votes::HttpVoteIo::new(http);
    let mentions = settle_period(
        &io,
        data,
        guild_config,
        period,
        new_period_start,
        new_period_season_override,
    )
    .await?;

    // Format headers
    let period_start = short_date_str(&period.start_time);
    let period_end = short_date_str(&period.end_time);
    let season_name = {
        let conn = data.db.conn();
        queries::get_current_season(&conn, guild_id)?
            .map(|s| s.name)
            .unwrap_or_else(|| "Season".to_string())
    };

    // Generate and post images
    let summary_data = crate::images::gym::summary::build_period_summary_png(
        &data.db,
        http,
        guild_id,
        period,
        "Weekly Summary - Period Complete",
    )
    .await?;

    let season_data =
        match crate::images::gym::season::build_season_stats_png(&data.db, http, guild_id).await {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::error!(
                    "Failed to build season stats image for guild {}: {}",
                    guild_id,
                    e
                );
                None
            }
        };

    let channel = ChannelId::new(guild_config.channel_id);

    let summary_header = format!(
        "**Weekly Summary — {} to {}**\n{}",
        period_start, period_end, mentions
    );
    channel
        .send_message(
            http,
            serenity::CreateMessage::new()
                .content(summary_header)
                .add_file(serenity::CreateAttachment::bytes(
                    summary_data,
                    "weekly_summary.png",
                )),
        )
        .await?;

    if let Some(season) = season_data {
        let season_header = format!("**{} Stats — totals through {}**", season_name, period_end);
        channel
            .send_message(
                http,
                serenity::CreateMessage::new()
                    .content(season_header)
                    .add_file(serenity::CreateAttachment::bytes(
                        season,
                        "season_stats.png",
                    )),
            )
            .await?;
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
    async fn settle_period_closes_pending_disputes() {
        for (yes, no, removed) in [(2, 0, true), (1, 1, false)] {
            let fx = dispute_fixture(&[1, 2, 3], &[1], 555);
            let (config, period) = {
                let conn = fx.data.db.conn();
                (
                    q::get_guild_config(&conn, GUILD).unwrap().unwrap(),
                    q::get_current_period(&conn, GUILD).unwrap().unwrap(),
                )
            };
            let io = FixedVoteIo::new(yes, no);
            settle_period(&io, &fx.data, &config, &period, None, Some(None))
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

use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::{File, People, Post};
use crate::db::Database;
use crate::db::gym::models::{GuildConfig, Period};
use crate::db::gym::queries;
use crate::images::gym::{season, summary};
use crate::util::time::{format_datetime, get_period_start_time, parse_datetime, period_end_after};

/// Where the period after a rollover starts and which season it belongs to.
#[derive(Debug, Clone, Copy, Default)]
pub struct NextPeriod {
    /// `None` starts it 7 days before its end; `Some(t)` starts it at `t` (an extra-long week).
    pub start: Option<DateTime<Utc>>,
    /// `None` assigns the current season, `Some(None)` leaves it unassigned, `Some(Some(id))` assigns season `id`.
    pub season: Option<Option<i64>>,
}

fn format_short_date(dt_str: &str) -> String {
    match parse_datetime(dt_str) {
        Ok(dt) => dt.format("%b %-d").to_string(),
        Err(_) => dt_str[..10].to_string(),
    }
}

/// Started guilds whose current period has ended by `now`.
pub fn due(conn: &Connection, now: DateTime<Utc>) -> Result<Vec<(GuildConfig, Period)>, Error> {
    let mut to_process = Vec::new();
    for guild in queries::get_started_guilds(conn)? {
        if let Some(period) = queries::get_current_period(conn, guild.guild_id)?
            && let Ok(end_time) = parse_datetime(&period.end_time)
            && now >= end_time
        {
            to_process.push((guild, period));
        }
    }
    Ok(to_process)
}

/// Writes `period`'s results, type counts and user totals, then closes it. Returns the archived user ids.
pub fn archive_period(
    conn: &Connection,
    guild_id: u64,
    period: &Period,
) -> Result<Vec<u64>, Error> {
    let user_ids = queries::get_users(conn, guild_id)?;
    let mut users_data = Vec::new();
    for user_id in user_ids {
        let total = queries::get_user_period_count(conn, period.id, user_id)?;
        let type_counts = queries::get_user_period_type_counts(conn, period.id, user_id)?;
        let goal_met = queries::evaluate_goal_met(conn, guild_id, user_id, period.id)?;
        users_data.push((user_id, total, goal_met, type_counts));
    }

    for (user_id, total, goal_met, type_counts) in &users_data {
        let on_loa =
            queries::get_active_loa_for_user(conn, guild_id, *user_id, &period.start_time)?
                .is_some();

        queries::insert_period_result(
            conn,
            period.id,
            *user_id,
            *total,
            if on_loa { false } else { *goal_met },
            on_loa,
        )?;
        let mut type_counts: Vec<_> = type_counts.iter().collect();
        type_counts.sort_by(|a, b| a.0.cmp(b.0));
        for (activity_type, count) in &type_counts {
            queries::insert_period_type_count(conn, period.id, *user_id, activity_type, **count)?;
        }
        let achieved_delta = if !on_loa && *goal_met { 1 } else { 0 };
        let missed_delta = if !on_loa && !*goal_met { 1 } else { 0 };
        queries::update_user_totals(
            conn,
            guild_id,
            *user_id,
            *total,
            achieved_delta,
            missed_delta,
        )?;
        for (activity_type, count) in &type_counts {
            queries::increment_user_type_total(conn, guild_id, *user_id, activity_type, **count)?;
        }
    }

    queries::close_current_period(conn, guild_id)?;
    Ok(users_data.into_iter().map(|(uid, ..)| uid).collect())
}

/// Archives `period`'s results, opens the next period, and returns the weekly summary and season stats posts.
pub fn rollover_period(
    db: &Database,
    guild_config: &GuildConfig,
    period: &Period,
    people: &People,
    now: DateTime<Utc>,
    next: NextPeriod,
) -> Result<Vec<Post>, Error> {
    let guild_id = guild_config.guild_id;

    let user_ids = {
        let conn = db.conn();
        archive_period(&conn, guild_id, period)?
    };

    {
        let conn = db.conn();

        let end = period_end_after(now, guild_config.rollover_hour);
        let start = next.start.unwrap_or_else(|| get_period_start_time(&end));
        let new_period_id = queries::insert_period(
            &conn,
            guild_id,
            &format_datetime(&start),
            &format_datetime(&end),
        )?;

        match next.season {
            None => {
                if let Some(season) = queries::get_current_season(&conn, guild_id)? {
                    queries::set_period_season(&conn, new_period_id, season.id)?;
                }
            }
            Some(None) => {}
            Some(Some(season_id)) => {
                queries::set_period_season(&conn, new_period_id, season_id)?;
            }
        }
    }

    let period_start = format_short_date(&period.start_time);
    let period_end = format_short_date(&period.end_time);
    let season_name = {
        let conn = db.conn();
        queries::get_current_season(&conn, guild_id)?
            .map(|s| s.name)
            .unwrap_or_else(|| "Season".to_string())
    };

    let summary_png = summary::build_period_summary_png(
        db,
        people,
        guild_id,
        period,
        "Weekly Summary - Period Complete",
    )?;

    let season_png = match season::build_season_stats_png(db, people, guild_id) {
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

    let mentions = user_ids
        .iter()
        .map(|uid| format!("<@{}>", uid))
        .collect::<Vec<_>>()
        .join(" ");
    let mut posts = vec![Post {
        content: format!(
            "**Weekly Summary — {} to {}**\n{}",
            period_start, period_end, mentions
        ),
        files: vec![File {
            name: "weekly_summary.png".to_string(),
            bytes: summary_png,
        }],
        react_with: Vec::new(),
    }];
    if let Some(bytes) = season_png {
        posts.push(Post {
            content: format!("**{} Stats — totals through {}**", season_name, period_end),
            files: vec![File {
                name: "season_stats.png".to_string(),
                bytes,
            }],
            react_with: Vec::new(),
        });
    }
    Ok(posts)
}

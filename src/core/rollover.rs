use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::{People, Post};
use crate::db::Database;
use crate::db::gym::models::{GuildConfig, Period};
use crate::db::gym::queries as q;
use crate::images::gym::{season, summary};
use crate::util::time::{
    format_datetime, get_period_start_time, parse_datetime, period_end_after, short_date_str,
};

#[derive(Debug, Clone, Copy, Default)]
pub enum PeriodStart {
    #[default]
    Natural,
    At(DateTime<Utc>),
}

#[derive(Debug, Clone, Copy, Default)]
pub enum SeasonAssignment {
    #[default]
    Current,
    Unassigned,
    Season(i64),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NextPeriod {
    pub start: PeriodStart,
    pub season: SeasonAssignment,
}

/// Started guilds whose current period has ended by `now`.
pub fn due(conn: &Connection, now: DateTime<Utc>) -> Result<Vec<(GuildConfig, Period)>, Error> {
    let mut to_process = Vec::new();
    for guild in q::get_started_guilds(conn)? {
        if let Some(period) = q::get_current_period(conn, guild.guild_id)?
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
    let user_ids = q::get_users(conn, guild_id)?;
    for &user_id in &user_ids {
        let total = q::get_user_period_count(conn, period.id, user_id)?;
        let goal_met = q::evaluate_goal_met(conn, guild_id, user_id, period.id)?;
        let on_loa =
            q::get_active_loa_for_user(conn, guild_id, user_id, &period.start_time)?.is_some();
        q::insert_period_result(conn, period.id, user_id, total, !on_loa && goal_met, on_loa)?;
        let mut counts: Vec<_> = q::get_user_period_type_counts(conn, period.id, user_id)?
            .into_iter()
            .collect();
        counts.sort_by(|a, b| a.0.cmp(&b.0));
        for (activity_type, count) in counts {
            q::insert_period_type_count(conn, period.id, user_id, &activity_type, count)?;
            q::increment_user_type_total(conn, guild_id, user_id, &activity_type, count)?;
        }
        let (achieved, missed) = if on_loa {
            (0, 0)
        } else if goal_met {
            (1, 0)
        } else {
            (0, 1)
        };
        q::update_user_totals(conn, guild_id, user_id, total, achieved, missed)?;
    }
    q::close_current_period(conn, guild_id)?;
    Ok(user_ids)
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
        let user_ids = archive_period(&conn, guild_id, period)?;
        let end = period_end_after(now, guild_config.rollover_hour);
        let start = match next.start {
            PeriodStart::Natural => get_period_start_time(&end),
            PeriodStart::At(time) => time,
        };
        let (start, end) = (format_datetime(&start), format_datetime(&end));
        let new_id = q::insert_period(&conn, guild_id, &start, &end)?;
        let season = match next.season {
            SeasonAssignment::Current => q::get_current_season(&conn, guild_id)?.map(|s| s.id),
            SeasonAssignment::Unassigned => None,
            SeasonAssignment::Season(id) => Some(id),
        };
        if let Some(season_id) = season {
            q::set_period_season(&conn, new_id, season_id)?;
        }
        user_ids
    };

    let period_start = short_date_str(&period.start_time);
    let period_end = short_date_str(&period.end_time);
    let season_name = {
        let conn = db.conn();
        q::get_current_season(&conn, guild_id)?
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

    let season_png = season::build_season_stats_png(db, people, guild_id)
        .inspect_err(|e| {
            tracing::error!("Failed to build season stats image for guild {guild_id}: {e}")
        })
        .ok();

    let summary_text = format!(
        "**Weekly Summary — {period_start} to {period_end}**\n{}",
        crate::util::mention::join_space(&user_ids)
    );
    let mut posts = vec![Post::with_file(
        summary_text,
        "weekly_summary.png",
        summary_png,
    )];
    if let Some(bytes) = season_png {
        posts.push(Post::with_file(
            format!("**{} Stats — totals through {}**", season_name, period_end),
            "season_stats.png",
            bytes,
        ));
    }
    Ok(posts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::gym::models::LoaStatus;
    use crate::db::gym::queries as q;
    use crate::db::testing::{self, GUILD};
    use std::collections::HashMap;

    #[test]
    fn archive_exempts_loa_and_counts_goals() {
        let (db, _) = testing::configured_guild(&[(10, 2), (11, 2), (12, 2)]);
        let conn = db.conn();
        let period = q::get_current_period(&conn, GUILD).unwrap().unwrap();
        q::initialize_activity_defaults(&conn, GUILD).unwrap();
        for uid in [10, 11] {
            for _ in 0..2 {
                q::insert_log(&conn, GUILD, uid, period.id, "push", "2025-06-02T10:00:00Z")
                    .unwrap();
            }
        }
        let loa = q::insert_loa_request(
            &conn,
            GUILD,
            11,
            "2025-06-01T00:00:00Z",
            1,
            99,
            "2025-06-02T00:00:00Z",
            &period.start_time,
            &period.end_time,
        )
        .unwrap();
        q::resolve_loa(&conn, loa, LoaStatus::Approved).unwrap();
        let archived = archive_period(&conn, GUILD, &period).unwrap();
        assert_eq!(archived.len(), 3);
        let results: HashMap<u64, _> = q::get_period_results(&conn, period.id)
            .unwrap()
            .into_iter()
            .map(|(u, t, m, e)| (u, (t, m, e)))
            .collect();
        assert_eq!(results[&10], (2, true, false));
        assert_eq!(results[&11], (2, false, true));
        assert_eq!(results[&12], (0, false, false));
        for (uid, expected) in [(10, (2, 1, 0)), (11, (2, 0, 0)), (12, (0, 0, 1))] {
            let totals: (i32, i32, i32) = conn
                .query_row(
                    "SELECT total_count, achieved_goals, missed_goals FROM gym_user_totals WHERE guild_id=?1 AND user_id=?2",
                    rusqlite::params![GUILD, uid],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                ).unwrap();
            assert_eq!(totals, expected, "user {uid}");
        }
    }
}

// Gym tracker database queries
// All table names prefixed with gym_

use super::models::*;
use crate::util::loa::covers_week;
use crate::util::time::parse_datetime;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;

pub(crate) type DbResult<T> = Result<T, rusqlite::Error>;

// ============================================================================
// Guild Config
// ============================================================================

pub fn get_guild_config(
    conn: &Connection,
    guild_id: u64,
) -> Result<Option<GuildConfig>, rusqlite::Error> {
    conn.query_row(
        "SELECT guild_id, channel_id, default_goal, started, COALESCE(rollover_hour, 12) FROM gym_guild_config WHERE guild_id = ?",
        [guild_id],
        |row| {
            Ok(GuildConfig {
                guild_id: row.get(0)?,
                channel_id: row.get(1)?,
                default_goal: row.get(2)?,
                started: row.get::<_, i32>(3)? != 0,
                rollover_hour: row.get::<_, u32>(4)?,
            })
        },
    )
    .optional()
}

pub fn insert_guild_config(
    conn: &Connection,
    guild_id: u64,
    channel_id: u64,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_guild_config (guild_id, channel_id) VALUES (?, ?)",
        [guild_id, channel_id],
    )?;
    Ok(())
}

pub fn update_guild_started(
    conn: &Connection,
    guild_id: u64,
    started: bool,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_guild_config SET started = ? WHERE guild_id = ?",
        params![started as i32, guild_id],
    )?;
    Ok(())
}

pub fn update_default_goal(
    conn: &Connection,
    guild_id: u64,
    goal: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_guild_config SET default_goal = ? WHERE guild_id = ?",
        params![goal, guild_id],
    )?;
    Ok(())
}

/// Update the total_goal for every user who is still "on the default" —
/// meaning their goal equals `old_goal` and they have no type or group customizations.
/// Returns the number of users updated.
pub fn update_default_goal_for_users(
    conn: &Connection,
    guild_id: u64,
    old_goal: i32,
    new_goal: i32,
) -> Result<usize, rusqlite::Error> {
    let rows = conn.execute(
        "UPDATE gym_user_goal_config
         SET total_goal = ?
         WHERE guild_id = ?
           AND total_goal = ?
           AND NOT EXISTS (
               SELECT 1 FROM gym_user_type_goals
               WHERE gym_user_type_goals.guild_id = gym_user_goal_config.guild_id
                 AND gym_user_type_goals.user_id = gym_user_goal_config.user_id
           )
           AND NOT EXISTS (
               SELECT 1 FROM gym_user_group_goals
               WHERE gym_user_group_goals.guild_id = gym_user_goal_config.guild_id
                 AND gym_user_group_goals.user_id = gym_user_goal_config.user_id
           )",
        params![new_goal, guild_id, old_goal],
    )?;
    Ok(rows)
}

pub fn update_rollover_hour(
    conn: &Connection,
    guild_id: u64,
    hour: u32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_guild_config SET rollover_hour = ? WHERE guild_id = ?",
        params![hour, guild_id],
    )?;
    Ok(())
}

// ============================================================================
// Activity Types
// ============================================================================

pub fn get_activity_types(
    conn: &Connection,
    guild_id: u64,
) -> Result<Vec<String>, rusqlite::Error> {
    let mut stmt =
        conn.prepare("SELECT name FROM gym_activity_types WHERE guild_id = ? ORDER BY name")?;
    let types = stmt
        .query_map([guild_id], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(types)
}

/// Inserts the default activity types and their groups for a newly set up guild.
pub fn initialize_activity_defaults(
    conn: &Connection,
    guild_id: u64,
) -> Result<(), rusqlite::Error> {
    use crate::db::gym::schema::{DEFAULT_ACTIVITY_GROUPS, DEFAULT_ACTIVITY_TYPES};
    for activity_type in DEFAULT_ACTIVITY_TYPES {
        insert_activity_type(conn, guild_id, activity_type)?;
    }
    for (group, types) in DEFAULT_ACTIVITY_GROUPS {
        let _ = insert_activity_group(conn, guild_id, group);
        for activity_type in *types {
            let _ = assign_type_to_group(conn, guild_id, activity_type, group);
        }
    }
    Ok(())
}

pub fn insert_activity_type(
    conn: &Connection,
    guild_id: u64,
    name: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT OR IGNORE INTO gym_activity_types (guild_id, name) VALUES (?, ?)",
        params![guild_id, name],
    )?;
    Ok(())
}

pub fn delete_activity_type(
    conn: &Connection,
    guild_id: u64,
    name: &str,
) -> Result<bool, rusqlite::Error> {
    let rows = conn.execute(
        "DELETE FROM gym_activity_types WHERE guild_id = ? AND name = ?",
        params![guild_id, name],
    )?;
    Ok(rows > 0)
}

pub fn activity_type_exists(
    conn: &Connection,
    guild_id: u64,
    name: &str,
) -> Result<bool, rusqlite::Error> {
    let count: i32 = conn.query_row(
        "SELECT COUNT(*) FROM gym_activity_types WHERE guild_id = ? AND name = ?",
        params![guild_id, name],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

// ============================================================================
// Users
// ============================================================================

pub fn get_users(conn: &Connection, guild_id: u64) -> Result<Vec<u64>, rusqlite::Error> {
    let mut stmt = conn.prepare("SELECT user_id FROM gym_users WHERE guild_id = ?")?;
    let users = stmt
        .query_map([guild_id], |row| row.get(0))?
        .collect::<Result<Vec<u64>, _>>()?;
    Ok(users)
}

/// Registered users plus anyone with archived results in the current season (all archived
/// users when no season is current).
pub fn get_known_users(conn: &Connection, guild_id: u64) -> Result<Vec<u64>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT user_id FROM gym_users WHERE guild_id = ?1
         UNION
         SELECT pr.user_id FROM gym_period_results pr
         JOIN gym_periods p ON pr.period_id = p.id
         WHERE p.guild_id = ?1 AND p.is_current = 0
           AND (
               NOT EXISTS (SELECT 1 FROM gym_seasons WHERE guild_id = ?1 AND is_current = 1)
               OR p.season_id = (SELECT id FROM gym_seasons WHERE guild_id = ?1 AND is_current = 1)
           )",
    )?;
    let users = stmt
        .query_map([guild_id], |row| row.get(0))?
        .collect::<Result<Vec<u64>, _>>()?;
    Ok(users)
}

pub fn get_eligible_voters(
    conn: &Connection,
    guild_id: u64,
    excluded: &[u64],
) -> DbResult<Vec<u64>> {
    let mut users = get_users(conn, guild_id)?;
    users.retain(|id| !excluded.contains(id));
    Ok(users)
}

pub fn user_exists(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
) -> Result<bool, rusqlite::Error> {
    let count: i32 = conn.query_row(
        "SELECT COUNT(*) FROM gym_users WHERE guild_id = ? AND user_id = ?",
        params![guild_id, user_id],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

pub fn insert_user(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    default_goal: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT OR IGNORE INTO gym_users (guild_id, user_id) VALUES (?, ?)",
        params![guild_id, user_id],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO gym_user_goal_config (guild_id, user_id, total_goal) VALUES (?, ?, ?)",
        params![guild_id, user_id, default_goal],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO gym_user_totals (guild_id, user_id) VALUES (?, ?)",
        params![guild_id, user_id],
    )?;
    Ok(())
}

pub fn delete_user(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
) -> Result<bool, rusqlite::Error> {
    let rows = conn.execute(
        "DELETE FROM gym_users WHERE guild_id = ? AND user_id = ?",
        params![guild_id, user_id],
    )?;
    // Also clean up related tables
    conn.execute(
        "DELETE FROM gym_user_goal_config WHERE guild_id = ? AND user_id = ?",
        params![guild_id, user_id],
    )?;
    conn.execute(
        "DELETE FROM gym_user_type_goals WHERE guild_id = ? AND user_id = ?",
        params![guild_id, user_id],
    )?;
    Ok(rows > 0)
}

// ============================================================================
// Periods
// ============================================================================

pub fn get_current_period(
    conn: &Connection,
    guild_id: u64,
) -> Result<Option<Period>, rusqlite::Error> {
    conn.query_row(
        "SELECT id, start_time, end_time FROM gym_periods WHERE guild_id = ? AND is_current = 1",
        [guild_id],
        |row| {
            Ok(Period {
                id: row.get(0)?,
                start_time: row.get(1)?,
                end_time: row.get(2)?,
            })
        },
    )
    .optional()
}

pub fn insert_period(
    conn: &Connection,
    guild_id: u64,
    start_time: &str,
    end_time: &str,
) -> Result<i64, rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_periods (guild_id, start_time, end_time, is_current) VALUES (?, ?, ?, 1)",
        params![guild_id, start_time, end_time],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn close_current_period(conn: &Connection, guild_id: u64) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_periods SET is_current = 0 WHERE guild_id = ? AND is_current = 1",
        [guild_id],
    )?;
    Ok(())
}

// ============================================================================
// Logs
// ============================================================================

pub fn insert_log(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    period_id: i64,
    activity_type: &str,
    logged_at: &str,
) -> Result<i64, rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_logs (guild_id, user_id, period_id, activity_type, logged_at) VALUES (?, ?, ?, ?, ?)",
        params![guild_id, user_id, period_id, activity_type, logged_at],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn get_user_period_count(
    conn: &Connection,
    period_id: i64,
    user_id: u64,
) -> Result<i32, rusqlite::Error> {
    conn.query_row(
        "SELECT COUNT(*) FROM gym_logs WHERE period_id = ? AND user_id = ?",
        params![period_id, user_id],
        |row| row.get(0),
    )
}

pub fn get_user_period_type_counts(
    conn: &Connection,
    period_id: i64,
    user_id: u64,
) -> Result<HashMap<String, i32>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT activity_type, COUNT(*) FROM gym_logs WHERE period_id = ? AND user_id = ? GROUP BY activity_type",
    )?;
    let mut counts = HashMap::new();
    let rows = stmt.query_map(params![period_id, user_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i32>(1)?))
    })?;
    for row in rows {
        let (activity_type, count) = row?;
        counts.insert(activity_type, count);
    }
    Ok(counts)
}

// ============================================================================
// User Goals
// ============================================================================

pub fn get_user_goal_config(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
) -> Result<Option<UserGoalConfig>, rusqlite::Error> {
    conn.query_row(
        "SELECT total_goal FROM gym_user_goal_config WHERE guild_id = ? AND user_id = ?",
        params![guild_id, user_id],
        |row| {
            Ok(UserGoalConfig {
                total_goal: row.get(0)?,
            })
        },
    )
    .optional()
}

/// A user's weekly total goal. Errors if the user has no goal set up.
pub fn get_user_total_goal(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
) -> Result<i32, crate::Error> {
    let gc = get_user_goal_config(conn, guild_id, user_id)?
        .ok_or_else(|| format!("<@{}> has no goal set up.", user_id))?;
    Ok(gc.total_goal)
}

/// Whether a user met all their goals (total, per-type, per-group) for a period, from its logs.
pub fn evaluate_goal_met(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    period_id: i64,
) -> Result<bool, crate::Error> {
    let total_goal = get_user_total_goal(conn, guild_id, user_id)?;
    let total_count = get_user_period_count(conn, period_id, user_id)?;
    let type_counts = get_user_period_type_counts(conn, period_id, user_id)?;
    let type_group_map = get_all_type_groups(conn, guild_id)?;

    // 1. Total minimum always required
    if total_count < total_goal {
        return Ok(false);
    }

    // 2. Any per-type minimums (additive — all must be met)
    let type_goals = get_user_type_goals(conn, guild_id, user_id)?;
    for (t, g) in &type_goals {
        if type_counts.get(t).copied().unwrap_or(0) < *g {
            return Ok(false);
        }
    }

    // 3. Any per-group minimums (additive — all must be met)
    let group_goals = get_user_group_goals(conn, guild_id, user_id)?;
    for (grp, goal) in &group_goals {
        let group_total: i32 = type_counts
            .iter()
            .filter(|(t, _)| type_group_map.get(*t).map(|g| g == grp).unwrap_or(false))
            .map(|(_, c)| c)
            .sum();
        if group_total < *goal {
            return Ok(false);
        }
    }

    Ok(true)
}

pub fn update_user_total_goal(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    goal: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_user_goal_config SET total_goal = ? WHERE guild_id = ? AND user_id = ?",
        params![goal, guild_id, user_id],
    )?;
    Ok(())
}

pub fn set_user_type_goal(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    activity_type: &str,
    goal: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_user_type_goals (guild_id, user_id, activity_type, goal) VALUES (?, ?, ?, ?)
         ON CONFLICT(guild_id, user_id, activity_type) DO UPDATE SET goal = excluded.goal",
        params![guild_id, user_id, activity_type, goal],
    )?;
    Ok(())
}

pub fn get_user_type_goals(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
) -> Result<Vec<(String, i32)>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT activity_type, goal FROM gym_user_type_goals WHERE guild_id = ? AND user_id = ? ORDER BY activity_type",
    )?;
    let goals = stmt
        .query_map(params![guild_id, user_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<Vec<(String, i32)>, _>>()?;
    Ok(goals)
}

// ============================================================================
// User Totals
// ============================================================================

pub fn update_user_totals(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    count_delta: i32,
    achieved_delta: i32,
    missed_delta: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_user_totals SET total_count = total_count + ?, achieved_goals = achieved_goals + ?, missed_goals = missed_goals + ? WHERE guild_id = ? AND user_id = ?",
        params![count_delta, achieved_delta, missed_delta, guild_id, user_id],
    )?;
    Ok(())
}

pub fn set_user_type_total(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    activity_type: &str,
    count: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_user_type_totals (guild_id, user_id, activity_type, count) VALUES (?, ?, ?, ?)
         ON CONFLICT(guild_id, user_id, activity_type) DO UPDATE SET count = excluded.count",
        params![guild_id, user_id, activity_type, count],
    )?;
    Ok(())
}

pub fn set_user_goal_stats(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    achieved: i32,
    missed: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_user_totals SET achieved_goals = ?, missed_goals = ? WHERE guild_id = ? AND user_id = ?",
        params![achieved, missed, guild_id, user_id],
    )?;
    Ok(())
}

// ============================================================================
// Started Guilds (for background task)
// ============================================================================

pub fn get_started_guilds(conn: &Connection) -> Result<Vec<GuildConfig>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT guild_id, channel_id, default_goal, started, COALESCE(rollover_hour, 12) FROM gym_guild_config WHERE started = 1"
    )?;
    let guilds = stmt
        .query_map([], |row| {
            Ok(GuildConfig {
                guild_id: row.get(0)?,
                channel_id: row.get(1)?,
                default_goal: row.get(2)?,
                started: row.get::<_, i32>(3)? != 0,
                rollover_hour: row.get::<_, u32>(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(guilds)
}

// ============================================================================
// Period Results
// ============================================================================

pub fn insert_period_result(
    conn: &Connection,
    period_id: i64,
    user_id: u64,
    total_count: i32,
    goal_met: bool,
    loa_exempt: bool,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_period_results (period_id, user_id, total_count, goal_met, loa_exempt) VALUES (?, ?, ?, ?, ?)",
        params![period_id, user_id, total_count, goal_met as i32, loa_exempt as i32],
    )?;
    Ok(())
}

pub fn insert_period_type_count(
    conn: &Connection,
    period_id: i64,
    user_id: u64,
    activity_type: &str,
    count: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_period_type_counts (period_id, user_id, activity_type, count) VALUES (?, ?, ?, ?)",
        params![period_id, user_id, activity_type, count],
    )?;
    Ok(())
}

pub fn increment_user_type_total(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    activity_type: &str,
    delta: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_user_type_totals (guild_id, user_id, activity_type, count) VALUES (?, ?, ?, ?)
         ON CONFLICT(guild_id, user_id, activity_type) DO UPDATE SET count = count + excluded.count",
        params![guild_id, user_id, activity_type, delta],
    )?;
    Ok(())
}

// ============================================================================
// Activity Groups
// ============================================================================

pub fn get_activity_groups(
    conn: &Connection,
    guild_id: u64,
) -> Result<Vec<String>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT group_name FROM gym_activity_groups WHERE guild_id = ? ORDER BY group_name",
    )?;
    let groups = stmt
        .query_map([guild_id], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(groups)
}

pub fn group_exists(
    conn: &Connection,
    guild_id: u64,
    group_name: &str,
) -> Result<bool, rusqlite::Error> {
    let count: i32 = conn.query_row(
        "SELECT COUNT(*) FROM gym_activity_groups WHERE guild_id = ? AND group_name = ?",
        params![guild_id, group_name],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

pub fn insert_activity_group(
    conn: &Connection,
    guild_id: u64,
    group_name: &str,
) -> Result<bool, rusqlite::Error> {
    let rows = conn.execute(
        "INSERT OR IGNORE INTO gym_activity_groups (guild_id, group_name) VALUES (?, ?)",
        params![guild_id, group_name],
    )?;
    Ok(rows > 0)
}

pub fn delete_activity_group(
    conn: &Connection,
    guild_id: u64,
    group_name: &str,
) -> Result<bool, rusqlite::Error> {
    let rows = conn.execute(
        "DELETE FROM gym_activity_groups WHERE guild_id = ? AND group_name = ?",
        params![guild_id, group_name],
    )?;
    Ok(rows > 0)
}

/// Assign an activity type to a group (replaces any previous assignment)
pub fn assign_type_to_group(
    conn: &Connection,
    guild_id: u64,
    activity_type: &str,
    group_name: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_type_group_map (guild_id, activity_type, group_name) VALUES (?, ?, ?)
         ON CONFLICT(guild_id, activity_type) DO UPDATE SET group_name = excluded.group_name",
        params![guild_id, activity_type, group_name],
    )?;
    Ok(())
}

/// Remove a type from its group
pub fn unassign_type_from_group(
    conn: &Connection,
    guild_id: u64,
    activity_type: &str,
) -> Result<bool, rusqlite::Error> {
    let rows = conn.execute(
        "DELETE FROM gym_type_group_map WHERE guild_id = ? AND activity_type = ?",
        params![guild_id, activity_type],
    )?;
    Ok(rows > 0)
}

/// Get the group a type belongs to, if any
pub fn get_type_group(
    conn: &Connection,
    guild_id: u64,
    activity_type: &str,
) -> Result<Option<String>, rusqlite::Error> {
    conn.query_row(
        "SELECT group_name FROM gym_type_group_map WHERE guild_id = ? AND activity_type = ?",
        params![guild_id, activity_type],
        |row| row.get(0),
    )
    .optional()
}

/// Get all types assigned to a group
pub fn get_group_types(
    conn: &Connection,
    guild_id: u64,
    group_name: &str,
) -> Result<Vec<String>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT activity_type FROM gym_type_group_map WHERE guild_id = ? AND group_name = ? ORDER BY activity_type"
    )?;
    let types = stmt
        .query_map(params![guild_id, group_name], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(types)
}

/// Get all type→group assignments for a guild
pub fn get_all_type_groups(
    conn: &Connection,
    guild_id: u64,
) -> Result<HashMap<String, String>, rusqlite::Error> {
    let mut stmt = conn
        .prepare("SELECT activity_type, group_name FROM gym_type_group_map WHERE guild_id = ?")?;
    let mut map = HashMap::new();
    let rows = stmt.query_map([guild_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (t, g) = row?;
        map.insert(t, g);
    }
    Ok(map)
}

// ============================================================================
// User Group Goals
// ============================================================================

pub fn set_user_group_goal(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    group_name: &str,
    goal: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_user_group_goals (guild_id, user_id, group_name, goal) VALUES (?, ?, ?, ?)
         ON CONFLICT(guild_id, user_id, group_name) DO UPDATE SET goal = excluded.goal",
        params![guild_id, user_id, group_name, goal],
    )?;
    Ok(())
}

pub fn get_user_group_goals(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
) -> Result<Vec<(String, i32)>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT group_name, goal FROM gym_user_group_goals WHERE guild_id = ? AND user_id = ? ORDER BY group_name"
    )?;
    let goals = stmt
        .query_map(params![guild_id, user_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<Result<Vec<(String, i32)>, _>>()?;
    Ok(goals)
}

// ============================================================================
// Completed Periods (for history)
// ============================================================================

/// Get the last `limit` completed (non-current) periods for a guild, ordered oldest→newest
pub fn get_completed_periods(
    conn: &Connection,
    guild_id: u64,
    limit: usize,
) -> Result<Vec<Period>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT id, start_time, end_time FROM gym_periods
         WHERE guild_id = ? AND is_current = 0
         ORDER BY start_time DESC LIMIT ?",
    )?;
    let mut periods: Vec<Period> = stmt
        .query_map(params![guild_id, limit as i64], |row| {
            Ok(Period {
                id: row.get(0)?,
                start_time: row.get(1)?,
                end_time: row.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    periods.reverse();
    Ok(periods)
}

// ============================================================================
// Season / All-completed-periods stats
// ============================================================================

/// Aggregate user stats across completed periods for a guild.
/// Pass season_id=Some(id) to scope to a season, or None for all-time.
pub fn get_season_user_stats(
    conn: &Connection,
    guild_id: u64,
    season_id: Option<i64>,
) -> Result<Vec<(u64, i32, i32, i32, i32)>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT pr.user_id,
                COALESCE(SUM(pr.total_count), 0),
                COALESCE(SUM(CASE WHEN pr.loa_exempt = 0 AND pr.goal_met = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN pr.loa_exempt = 0 AND pr.goal_met = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN pr.loa_exempt = 1 THEN 1 ELSE 0 END), 0)
         FROM gym_period_results pr
         JOIN gym_periods p ON pr.period_id = p.id
         WHERE p.guild_id = ? AND p.is_current = 0 AND (? IS NULL OR p.season_id = ?)
         GROUP BY pr.user_id
         ORDER BY 2 DESC",
    )?;
    let rows = stmt
        .query_map(params![guild_id, season_id, season_id], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, i32>(1)?,
                row.get::<_, i32>(2)?,
                row.get::<_, i32>(3)?,
                row.get::<_, i32>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Aggregate per-activity counts across completed periods for a guild.
/// Pass season_id=Some(id) to scope to a season, or None for all-time.
pub fn get_season_type_stats(
    conn: &Connection,
    guild_id: u64,
    season_id: Option<i64>,
) -> Result<HashMap<u64, HashMap<String, i32>>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT ptc.user_id, ptc.activity_type, COALESCE(SUM(ptc.count), 0)
         FROM gym_period_type_counts ptc
         JOIN gym_periods p ON ptc.period_id = p.id
         WHERE p.guild_id = ? AND p.is_current = 0 AND (? IS NULL OR p.season_id = ?)
         GROUP BY ptc.user_id, ptc.activity_type",
    )?;
    let mut map: HashMap<u64, HashMap<String, i32>> = HashMap::new();
    let rows = stmt.query_map(params![guild_id, season_id, season_id], |row| {
        Ok((
            row.get::<_, u64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i32>(2)?,
        ))
    })?;
    for row in rows {
        let (uid, t, c) = row?;
        map.entry(uid).or_default().insert(t, c);
    }
    Ok(map)
}

/// How many completed periods exist for a guild (or within a season).
pub fn get_completed_period_count(
    conn: &Connection,
    guild_id: u64,
    season_id: Option<i64>,
) -> Result<i32, rusqlite::Error> {
    conn.query_row(
        "SELECT COUNT(*) FROM gym_periods WHERE guild_id = ? AND is_current = 0 AND (? IS NULL OR season_id = ?)",
        params![guild_id, season_id, season_id],
        |row| row.get(0),
    )
}

// ============================================================================
// Seasons
// ============================================================================

fn row_to_season(row: &rusqlite::Row<'_>) -> Result<Season, rusqlite::Error> {
    Ok(Season {
        id: row.get(0)?,
        name: row.get(1)?,
        start_time: row.get(2)?,
        end_time: row.get(3)?,
        is_current: row.get::<_, i32>(4)? != 0,
    })
}

pub fn get_current_season(
    conn: &Connection,
    guild_id: u64,
) -> Result<Option<Season>, rusqlite::Error> {
    conn.query_row(
        "SELECT id, name, start_time, end_time, is_current
         FROM gym_seasons WHERE guild_id = ? AND is_current = 1",
        [guild_id],
        row_to_season,
    )
    .optional()
}

pub fn get_all_seasons(conn: &Connection, guild_id: u64) -> Result<Vec<Season>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT id, name, start_time, end_time, is_current
         FROM gym_seasons WHERE guild_id = ? ORDER BY id ASC",
    )?;
    stmt.query_map([guild_id], row_to_season)?
        .collect::<Result<Vec<_>, _>>()
}

pub fn count_seasons(conn: &Connection, guild_id: u64) -> Result<i32, rusqlite::Error> {
    conn.query_row(
        "SELECT COUNT(*) FROM gym_seasons WHERE guild_id = ?",
        [guild_id],
        |row| row.get(0),
    )
}

/// Create a new season. Returns the new season's id.
pub fn insert_season(
    conn: &Connection,
    guild_id: u64,
    name: &str,
    start_time: &str,
) -> Result<i64, rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_seasons (guild_id, name, start_time, is_current) VALUES (?, ?, ?, 1)",
        params![guild_id, name, start_time],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Close the current season (sets end_time and is_current=0).
pub fn close_current_season(
    conn: &Connection,
    guild_id: u64,
    end_time: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_seasons SET is_current = 0, end_time = ? WHERE guild_id = ? AND is_current = 1",
        params![end_time, guild_id],
    )?;
    Ok(())
}

/// Tag a period with a season (used at rollover and when starting a season).
pub fn set_period_season(
    conn: &Connection,
    period_id: i64,
    season_id: i64,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_periods SET season_id = ? WHERE id = ?",
        params![season_id, period_id],
    )?;
    Ok(())
}

/// Shorten a period (used when a week is closed early).
pub fn update_period_end(
    conn: &Connection,
    period_id: i64,
    end_time: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_periods SET end_time = ? WHERE id = ?",
        params![end_time, period_id],
    )?;
    Ok(())
}

/// Take a period out of any season (it becomes off-season).
pub fn clear_period_season(conn: &Connection, period_id: i64) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_periods SET season_id = NULL WHERE id = ?",
        [period_id],
    )?;
    Ok(())
}

/// Tag all periods for a guild that have no season yet (retroactive Szn 1 assignment).
pub fn tag_unassigned_periods(
    conn: &Connection,
    guild_id: u64,
    season_id: i64,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_periods SET season_id = ? WHERE guild_id = ? AND season_id IS NULL",
        params![season_id, guild_id],
    )?;
    Ok(())
}

/// Get all period results for a given period
pub fn get_period_results(
    conn: &Connection,
    period_id: i64,
) -> Result<Vec<(u64, i32, bool, bool)>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT user_id, total_count, goal_met, COALESCE(loa_exempt, 0) FROM gym_period_results WHERE period_id = ?"
    )?;
    let rows = stmt.query_map([period_id], |row| {
        Ok((
            row.get::<_, u64>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, i32>(2)? != 0,
            row.get::<_, i32>(3)? != 0,
        ))
    })?;
    rows.collect()
}

// ============================================================================
// Retroactive logging support
// ============================================================================

/// Increment total_count in gym_period_results for a past period.
/// Inserts with goal_met=0 if the row doesn't exist yet (e.g. user added after the period closed).
pub fn increment_period_result_count(
    conn: &Connection,
    period_id: i64,
    user_id: u64,
    delta: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_period_results (period_id, user_id, total_count, goal_met) VALUES (?, ?, ?, 0)
         ON CONFLICT(period_id, user_id) DO UPDATE SET total_count = total_count + excluded.total_count",
        params![period_id, user_id, delta],
    )?;
    Ok(())
}

/// Increment (or insert) a per-type count in gym_period_type_counts for a past period.
pub fn increment_period_type_count_upsert(
    conn: &Connection,
    period_id: i64,
    user_id: u64,
    activity_type: &str,
    delta: i32,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_period_type_counts (period_id, user_id, activity_type, count) VALUES (?, ?, ?, ?)
         ON CONFLICT(period_id, user_id, activity_type) DO UPDATE SET count = count + excluded.count",
        params![period_id, user_id, activity_type, delta],
    )?;
    Ok(())
}

/// Set the stored goal result for a user in a closed period.
pub fn set_period_goal_met(
    conn: &Connection,
    period_id: i64,
    user_id: u64,
    goal_met: bool,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE gym_period_results SET goal_met = ? WHERE period_id = ? AND user_id = ?",
        params![goal_met as i32, period_id, user_id],
    )?;
    Ok(())
}

/// Re-check a closed period's stored goal result against its logs; if wrong, fix it and move
/// one count between achieved/missed. LOA weeks are skipped. Returns true if it changed.
pub fn reevaluate_period_loa(
    conn: &Connection,
    guild_id: u64,
    period_id: i64,
    period_start: &str,
    user_id: u64,
    stored_goal_met: bool,
    stored_loa_exempt: bool,
) -> Result<Option<bool>, crate::Error> {
    let on_loa = get_active_loa_for_user(conn, guild_id, user_id, period_start)?.is_some();
    if on_loa == stored_loa_exempt {
        return Ok(None);
    }
    let (goal_met, achieved_delta, missed_delta) = if on_loa {
        if stored_goal_met {
            (false, -1, 0)
        } else {
            (false, 0, -1)
        }
    } else {
        let met = evaluate_goal_met(conn, guild_id, user_id, period_id)?;
        if met { (true, 1, 0) } else { (false, 0, 1) }
    };
    conn.execute(
        "UPDATE gym_period_results SET goal_met = ?, loa_exempt = ? WHERE period_id = ? AND user_id = ?",
        params![goal_met as i32, on_loa as i32, period_id, user_id],
    )?;
    update_user_totals(conn, guild_id, user_id, 0, achieved_delta, missed_delta)?;
    Ok(Some(on_loa))
}

pub fn reevaluate_period_goal(
    conn: &Connection,
    guild_id: u64,
    period_id: i64,
    user_id: u64,
    stored_goal_met: bool,
    loa_exempt: bool,
) -> Result<bool, crate::Error> {
    if loa_exempt {
        return Ok(false);
    }
    let goal_met = evaluate_goal_met(conn, guild_id, user_id, period_id)?;
    if goal_met == stored_goal_met {
        return Ok(false);
    }
    set_period_goal_met(conn, period_id, user_id, goal_met)?;
    let (achieved_delta, missed_delta) = if goal_met { (1, -1) } else { (-1, 1) };
    update_user_totals(conn, guild_id, user_id, 0, achieved_delta, missed_delta)?;
    Ok(true)
}

/// Log a workout into a closed period, updating its archived results, all-time totals,
/// and goal result.
pub fn backfill_log(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    period_id: i64,
    activity_type: &str,
    logged_at: &str,
) -> Result<(), crate::Error> {
    let stored = get_period_results(conn, period_id)?
        .into_iter()
        .find(|(uid, ..)| *uid == user_id)
        .map(|(_, _, goal_met, loa_exempt)| (goal_met, loa_exempt));

    insert_log(conn, guild_id, user_id, period_id, activity_type, logged_at)?;
    increment_period_type_count_upsert(conn, period_id, user_id, activity_type, 1)?;
    increment_period_result_count(conn, period_id, user_id, 1)?;
    update_user_totals(conn, guild_id, user_id, 1, 0, 0)?;
    increment_user_type_total(conn, guild_id, user_id, activity_type, 1)?;

    let (goal_met, loa_exempt) = match stored {
        Some(result) => result,
        None => {
            // New result row starts as a miss; count it like rollover would have
            update_user_totals(conn, guild_id, user_id, 0, 0, 1)?;
            (false, false)
        }
    };
    reevaluate_period_goal(conn, guild_id, period_id, user_id, goal_met, loa_exempt)?;
    Ok(())
}

// ============================================================================
// History type breakdown queries
// ============================================================================

/// Get per-type counts for ALL users in a period.
/// Returns HashMap<user_id, Vec<(type, count)>> sorted by count desc per user.
pub fn get_all_period_type_counts(
    conn: &Connection,
    period_id: i64,
) -> Result<HashMap<u64, Vec<(String, i32)>>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT user_id, activity_type, count FROM gym_period_type_counts
         WHERE period_id = ? ORDER BY count DESC",
    )?;
    let mut map: HashMap<u64, Vec<(String, i32)>> = HashMap::new();
    let rows = stmt.query_map([period_id], |row| {
        Ok((
            row.get::<_, u64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i32>(2)?,
        ))
    })?;
    for row in rows {
        let (uid, t, c) = row?;
        map.entry(uid).or_default().push((t, c));
    }
    Ok(map)
}

/// Get ALL completed periods in a season (no limit), oldest→newest.
/// Deduplicates by (start_time, end_time) — keeps the highest-id period per date range.
pub fn get_all_completed_periods_in_season(
    conn: &Connection,
    guild_id: u64,
    season_id: i64,
) -> Result<Vec<Period>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT id, start_time, end_time FROM gym_periods
         WHERE guild_id = ? AND is_current = 0 AND season_id = ?
           AND id IN (
               SELECT MAX(id) FROM gym_periods
               WHERE guild_id = ? AND is_current = 0 AND season_id = ?
               GROUP BY start_time, end_time
           )
         ORDER BY start_time ASC",
    )?;
    stmt.query_map(params![guild_id, season_id, guild_id, season_id], |row| {
        Ok(Period {
            id: row.get(0)?,
            start_time: row.get(1)?,
            end_time: row.get(2)?,
        })
    })?
    .collect::<Result<Vec<_>, _>>()
}

/// Get ALL completed periods for a guild (no limit), oldest→newest.
/// Deduplicates by (start_time, end_time) — keeps the highest-id period per date range.
pub fn get_all_completed_periods(
    conn: &Connection,
    guild_id: u64,
) -> Result<Vec<Period>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT id, start_time, end_time FROM gym_periods
         WHERE guild_id = ? AND is_current = 0
           AND id IN (
               SELECT MAX(id) FROM gym_periods
               WHERE guild_id = ? AND is_current = 0
               GROUP BY start_time, end_time
           )
         ORDER BY start_time ASC",
    )?;
    stmt.query_map(params![guild_id, guild_id], |row| {
        Ok(Period {
            id: row.get(0)?,
            start_time: row.get(1)?,
            end_time: row.get(2)?,
        })
    })?
    .collect::<Result<Vec<_>, _>>()
}

// ============================================================================
// Goal change history
// ============================================================================

/// Record a goal configuration change for a user. `description` is a human-readable
/// summary like "total goal → 5" or "added: push ≥ 3".
pub fn record_goal_change(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    changed_at: &str,
    description: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_goal_history (guild_id, user_id, changed_at, description) VALUES (?, ?, ?, ?)",
        params![guild_id, user_id, changed_at, description],
    )?;
    Ok(())
}

/// Get ALL goal changes for a user, oldest→newest.
pub fn get_all_goal_changes(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
) -> Result<Vec<(String, String)>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT changed_at, description FROM gym_goal_history
         WHERE guild_id = ? AND user_id = ?
         ORDER BY changed_at ASC",
    )?;
    stmt.query_map(params![guild_id, user_id], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect::<Result<Vec<_>, _>>()
}

// ============================================================================
// Log message / attachment / reaction tracking (groundwork for end-of-season)
// ============================================================================

/// Store a Discord message ID for a log post.
pub fn insert_log_message(
    conn: &Connection,
    message_id: u64,
    guild_id: u64,
    channel_id: u64,
    period_id: i64,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT OR IGNORE INTO gym_log_messages (message_id, guild_id, channel_id, period_id) VALUES (?, ?, ?, ?)",
        params![message_id, guild_id, channel_id, period_id],
    )?;
    Ok(())
}

/// Look up which guild a log message belongs to (for reaction tracking).
pub fn get_log_message_guild(
    conn: &Connection,
    message_id: u64,
) -> Result<Option<u64>, rusqlite::Error> {
    conn.query_row(
        "SELECT guild_id FROM gym_log_messages WHERE message_id = ?",
        [message_id],
        |row| row.get(0),
    )
    .optional()
}

/// Store an image attachment URL from a log command.
pub fn insert_log_attachment(
    conn: &Connection,
    message_id: u64,
    guild_id: u64,
    user_id: u64,
    url: &str,
    filename: &str,
    uploaded_at: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO gym_log_attachments (message_id, guild_id, user_id, url, filename, uploaded_at) VALUES (?, ?, ?, ?, ?, ?)",
        params![message_id, guild_id, user_id, url, filename, uploaded_at],
    )?;
    Ok(())
}

/// Record a 🔥 reaction on a log post (upsert — idempotent).
pub fn upsert_log_reaction(
    conn: &Connection,
    message_id: u64,
    reactor_user_id: u64,
    reacted_at: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT OR IGNORE INTO gym_log_reactions (message_id, reactor_user_id, reacted_at) VALUES (?, ?, ?)",
        params![message_id, reactor_user_id, reacted_at],
    )?;
    Ok(())
}

/// Remove a 🔥 reaction (user un-reacted).
pub fn remove_log_reaction(
    conn: &Connection,
    message_id: u64,
    reactor_user_id: u64,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "DELETE FROM gym_log_reactions WHERE message_id = ? AND reactor_user_id = ?",
        params![message_id, reactor_user_id],
    )?;
    Ok(())
}

// ============================================================================
// Leave of Absence (LOA)
// ============================================================================

/// Insert a new LOA request. `loa_start` and `loa_end` are stored immediately so the
/// window is known regardless of when the vote resolves.
pub fn insert_loa_request(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    requested_at: &str,
    weeks: i64,
    vote_channel_id: u64,
    vote_ends_at: &str,
    loa_start: &str,
    loa_end: &str,
) -> DbResult<i64> {
    conn.execute(
        "INSERT INTO gym_loa_requests (guild_id, user_id, requested_at, weeks, vote_channel_id, vote_ends_at, loa_start, loa_end) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        params![guild_id, user_id, requested_at, weeks, vote_channel_id, vote_ends_at, loa_start, loa_end],
    )?;
    Ok(conn.last_insert_rowid())
}

const POSTING_PREDICATE: &str =
    "guild_id = ? AND period_id = ? AND activity_type = ? AND logged_at = ?";

fn vote_from_row(row: &rusqlite::Row, table: VoteTable) -> DbResult<VoteRecord> {
    let guild_id = row.get(1)?;
    let kind = match table {
        VoteTable::Loa => VoteKind::Loa {
            user_id: row.get(4)?,
            weeks: row.get(5)?,
            window: row
                .get::<_, Option<String>>(6)?
                .zip(row.get(7)?)
                .map(|(start, end)| LoaWindow { start, end }),
        },
        VoteTable::Dispute => VoteKind::Dispute {
            key: PostingKey {
                guild_id,
                period_id: row.get(4)?,
                activity_type: row.get(5)?,
                logged_at: row.get(6)?,
            },
        },
    };
    Ok(VoteRecord {
        id: row.get(0)?,
        guild_id,
        channel_id: row.get(3)?,
        message_id: row.get(2)?,
        kind,
    })
}

fn pending_rows(
    c: &Connection,
    t: VoteTable,
    f: &str,
    p: &[&dyn rusqlite::ToSql],
) -> DbResult<Vec<VoteRecord>> {
    let sql = format!("{} WHERE status = ? AND {f}", t.select());
    let pending = t.pending_status();
    let bind = std::iter::once(&pending as &dyn rusqlite::ToSql).chain(p.iter().copied());
    let mut stmt = c.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(bind), |row| {
        vote_from_row(row, t)
    })?;
    rows.collect()
}

pub fn set_vote_message(c: &Connection, t: VoteTable, id: i64, msg: u64) -> DbResult<()> {
    let sql = format!("UPDATE {} SET vote_message_id = ? WHERE id = ?", t.name());
    c.execute(&sql, params![msg, id])?;
    Ok(())
}

fn update_vote_status(c: &Connection, t: VoteTable, id: i64, st: &str) -> DbResult<bool> {
    let sql = format!(
        "UPDATE {} SET status = ? WHERE id = ? AND status = ?",
        t.name()
    );
    Ok(c.execute(&sql, params![st, id, t.pending_status()])? > 0)
}

pub fn resolve_loa(conn: &Connection, id: i64, status: LoaStatus) -> DbResult<bool> {
    update_vote_status(conn, VoteTable::Loa, id, status.as_str())
}

pub fn resolve_dispute(conn: &Connection, id: i64, status: DisputeStatus) -> DbResult<bool> {
    update_vote_status(conn, VoteTable::Dispute, id, status.as_str())
}

/// Return the earliest vote_ends_at across all pending votes (for smart sleep).
pub fn get_earliest_pending_vote_end(conn: &Connection) -> Option<String> {
    conn.query_row(
        "SELECT MIN(vote_ends_at) FROM (SELECT vote_ends_at FROM gym_loa_requests WHERE status = ? UNION ALL SELECT vote_ends_at FROM gym_log_disputes WHERE status = ?)",
        [LoaStatus::Pending.as_str(), DisputeStatus::Pending.as_str()],
        |row| row.get(0),
    )
    .ok()
    .flatten()
}

pub fn get_pending_loa_for_user(c: &Connection, g: u64, u: u64) -> DbResult<Option<VoteRecord>> {
    let rows = pending_rows(c, VoteTable::Loa, "guild_id = ? AND user_id = ?", &[&g, &u])?;
    Ok(rows.into_iter().next())
}

pub fn get_pending_vote_by_message(c: &Connection, msg: u64) -> DbResult<Option<VoteRecord>> {
    for t in [VoteTable::Loa, VoteTable::Dispute] {
        let rows = pending_rows(c, t, "vote_message_id = ?", &[&msg])?;
        if let Some(vote) = rows.into_iter().next() {
            return Ok(Some(vote));
        }
    }
    Ok(None)
}

pub fn get_expired_pending_votes(c: &Connection, now: &str) -> DbResult<Vec<VoteRecord>> {
    let mut votes = Vec::new();
    for t in [VoteTable::Loa, VoteTable::Dispute] {
        votes.extend(pending_rows(c, t, "vote_ends_at <= ?", &[&now])?);
    }
    Ok(votes)
}

pub fn get_active_loa_for_user(
    c: &Connection,
    g: u64,
    u: u64,
    start: &str,
) -> DbResult<Option<VoteRecord>> {
    let Ok(week) = parse_datetime(start) else {
        return Ok(None);
    };
    let sql = format!(
        "{} WHERE guild_id = ? AND user_id = ? AND status IN (?, ?) AND loa_start IS NOT NULL AND loa_end IS NOT NULL ORDER BY id",
        VoteTable::Loa.select()
    );
    let mut stmt = c.prepare(&sql)?;
    let statuses = [LoaStatus::Approved.as_str(), LoaStatus::Pending.as_str()];
    let rows = stmt.query_map(params![g, u, statuses[0], statuses[1]], |row| {
        vote_from_row(row, VoteTable::Loa)
    })?;
    let loas = rows.collect::<DbResult<Vec<_>>>()?;
    Ok(loas.into_iter().find(|v| matches!(&v.kind, VoteKind::Loa { window: Some(w), .. } if matches!((parse_datetime(&w.start), parse_datetime(&w.end)), (Ok(s), Ok(e)) if covers_week(s, e, week)))))
}

pub fn set_log_message(
    c: &Connection,
    g: u64,
    p: i64,
    kind: &str,
    at: &str,
    ch: u64,
    msg: u64,
) -> DbResult<()> {
    let bind = params![ch, msg, g, p, kind, at];
    c.execute(
        &format!("UPDATE gym_logs SET channel_id = ?, message_id = ? WHERE {POSTING_PREDICATE}"),
        bind,
    )?;
    Ok(())
}

pub fn get_disputable_postings(conn: &Connection, guild_id: u64) -> DbResult<Vec<Posting>> {
    const SQL: &str = "SELECT MIN(l.id), l.period_id, l.activity_type, l.logged_at, MAX(l.channel_id), MAX(l.message_id), GROUP_CONCAT(l.user_id) FROM gym_logs l JOIN gym_periods p ON p.id = l.period_id WHERE l.guild_id = ? AND p.is_current = 1 AND NOT EXISTS (SELECT 1 FROM gym_log_disputes d WHERE d.guild_id = l.guild_id AND d.period_id = l.period_id AND d.activity_type = l.activity_type AND d.logged_at = l.logged_at) GROUP BY l.period_id, l.activity_type, l.logged_at ORDER BY l.logged_at DESC";
    let mut stmt = conn.prepare(SQL)?;
    let rows = stmt.query_map([guild_id], |row| {
        let (p, a, l): (i64, String, String) = (row.get(1)?, row.get(2)?, row.get(3)?);
        let key = PostingKey {
            guild_id,
            period_id: p,
            activity_type: a,
            logged_at: l,
        };
        let msg = row.get::<_, Option<u64>>(4)?.zip(row.get(5)?);
        let message = msg.map(|(c, m)| MessageRef {
            channel_id: c,
            message_id: m,
        });
        let raw: String = row.get(6)?;
        let user_ids = raw.split(',').filter_map(|id| id.parse().ok()).collect();
        Ok(Posting {
            log_id: row.get(0)?,
            key,
            message,
            user_ids,
        })
    })?;
    rows.collect()
}

pub fn insert_dispute(
    c: &Connection,
    post: &Posting,
    by: u64,
    at: &str,
    ch: u64,
    ends: &str,
) -> DbResult<i64> {
    let k = &post.key;
    let sql = "INSERT INTO gym_log_disputes (guild_id, period_id, activity_type, logged_at, opened_by, opened_at, vote_channel_id, vote_ends_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)";
    let bind = params![
        k.guild_id,
        k.period_id,
        k.activity_type,
        k.logged_at,
        by,
        at,
        ch,
        ends
    ];
    c.execute(sql, bind)?;
    Ok(c.last_insert_rowid())
}

pub fn delete_dispute(conn: &Connection, id: i64) -> DbResult<()> {
    conn.execute("DELETE FROM gym_log_disputes WHERE id = ?", [id])?;
    Ok(())
}

pub fn get_pending_disputes(conn: &Connection, guild_id: u64) -> DbResult<Vec<VoteRecord>> {
    pending_rows(conn, VoteTable::Dispute, "guild_id = ?", &[&guild_id])
}

pub fn get_disputed_users(c: &Connection, key: &PostingKey) -> DbResult<Vec<u64>> {
    let sql = format!("SELECT DISTINCT user_id FROM gym_logs WHERE {POSTING_PREDICATE}");
    let mut stmt = c.prepare(&sql)?;
    let bind = params![
        key.guild_id,
        key.period_id,
        key.activity_type,
        key.logged_at
    ];
    let rows = stmt.query_map(bind, |row| row.get(0))?;
    rows.collect()
}

pub fn remove_disputed_logs(c: &Connection, key: &PostingKey) -> DbResult<()> {
    let bind = params![
        key.guild_id,
        key.period_id,
        key.activity_type,
        key.logged_at
    ];
    for table in "gym_log_messages gym_log_attachments gym_log_reactions".split_whitespace() {
        c.execute(&format!("DELETE FROM {table} WHERE message_id IN (SELECT message_id FROM gym_logs WHERE {POSTING_PREDICATE})"), bind)?;
    }
    c.execute(
        &format!("DELETE FROM gym_logs WHERE {POSTING_PREDICATE}"),
        bind,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::db::testing::{LOGGED_AT, configured_guild, dispute_fixture};

    const GUILD: u64 = 1;
    const USER: u64 = 10;

    fn setup(total_goal: i32) -> (Database, i64) {
        configured_guild(&[(USER, total_goal)])
    }

    fn log(conn: &Connection, period_id: i64, activity_type: &str, n: usize) {
        for _ in 0..n {
            insert_log(
                conn,
                GUILD,
                USER,
                period_id,
                activity_type,
                "2025-06-02T00:00:00Z",
            )
            .unwrap();
        }
    }

    #[test]
    fn total_goal_met_only_at_threshold() {
        let (db, period) = setup(3);
        let conn = db.conn();
        log(&conn, period, "push", 2);
        assert!(!evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
        log(&conn, period, "push", 1);
        assert!(evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
    }

    #[test]
    fn type_minimum_required_even_when_total_met() {
        let (db, period) = setup(2);
        let conn = db.conn();
        set_user_type_goal(&conn, GUILD, USER, "push", 2).unwrap();
        log(&conn, period, "pull", 2);
        assert!(!evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
        log(&conn, period, "push", 2);
        assert!(evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
    }

    #[test]
    fn group_minimum_counts_only_types_in_that_group() {
        let (db, period) = setup(2);
        let conn = db.conn();
        insert_activity_group(&conn, GUILD, "lift").unwrap();
        assign_type_to_group(&conn, GUILD, "push", "lift").unwrap();
        set_user_group_goal(&conn, GUILD, USER, "lift", 2).unwrap();
        log(&conn, period, "run", 2);
        assert!(!evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
        log(&conn, period, "push", 2);
        assert!(evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
    }

    #[test]
    fn only_counts_logs_in_the_given_period() {
        let (db, period) = setup(2);
        let conn = db.conn();
        let other =
            insert_period(&conn, GUILD, "2025-06-08T12:00:00Z", "2025-06-15T12:00:00Z").unwrap();
        log(&conn, other, "push", 2);
        assert!(!evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
        assert!(evaluate_goal_met(&conn, GUILD, USER, other).unwrap());
    }

    #[test]
    fn user_without_goal_row_errors() {
        let (db, period) = setup(2);
        let conn = db.conn();
        assert!(evaluate_goal_met(&conn, GUILD, 20, period).is_err());
    }

    #[test]
    fn type_and_group_minimums_must_all_hold() {
        let (db, period) = setup(3);
        let conn = db.conn();
        insert_activity_group(&conn, GUILD, "cardio").unwrap();
        assign_type_to_group(&conn, GUILD, "run", "cardio").unwrap();
        assign_type_to_group(&conn, GUILD, "bike", "cardio").unwrap();
        set_user_type_goal(&conn, GUILD, USER, "push", 1).unwrap();
        set_user_group_goal(&conn, GUILD, USER, "cardio", 2).unwrap();
        // total 3 and push ≥ 1 met, cardio 1/2 → not met
        log(&conn, period, "push", 2);
        log(&conn, period, "run", 1);
        assert!(!evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
        // different type in the same group completes cardio
        log(&conn, period, "bike", 1);
        assert!(evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
    }

    /// (total_count, achieved_goals, missed_goals) from gym_user_totals
    fn totals(conn: &Connection) -> (i32, i32, i32) {
        conn.query_row(
            "SELECT total_count, achieved_goals, missed_goals FROM gym_user_totals WHERE guild_id = ? AND user_id = ?",
            params![GUILD, USER],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    /// Stored (total_count, goal_met, loa_exempt) for USER in a period
    fn result(conn: &Connection, period_id: i64) -> Option<(i32, bool, bool)> {
        get_period_results(conn, period_id)
            .unwrap()
            .into_iter()
            .find(|(uid, ..)| *uid == USER)
            .map(|(_, total, met, loa)| (total, met, loa))
    }

    /// Simulate rollover having closed `period` for USER with `count` logs and a miss.
    fn rolled_over_miss(conn: &Connection, period_id: i64, count: usize, loa_exempt: bool) {
        log(conn, period_id, "push", count);
        insert_period_result(conn, period_id, USER, count as i32, false, loa_exempt).unwrap();
        let missed = if loa_exempt { 0 } else { 1 };
        update_user_totals(conn, GUILD, USER, count as i32, 0, missed).unwrap();
    }

    #[test]
    fn known_users_cover_registered_and_current_season_departed() {
        let (db, old_period) = crate::db::testing::configured_guild(&[(USER, 4), (11, 4)]);
        let conn = db.conn();

        let old_season = insert_season(&conn, GUILD, "Szn 1", "2025-01-01T00:00:00Z").unwrap();
        set_period_season(&conn, old_period, old_season).unwrap();
        insert_period_result(&conn, old_period, 30, 1, false, false).unwrap();
        close_current_period(&conn, GUILD).unwrap();
        close_current_season(&conn, GUILD, "2025-02-01T00:00:00Z").unwrap();

        let season = insert_season(&conn, GUILD, "Szn 2", "2025-02-01T00:00:00Z").unwrap();
        let period =
            insert_period(&conn, GUILD, "2025-02-02T12:00:00Z", "2025-02-09T12:00:00Z").unwrap();
        set_period_season(&conn, period, season).unwrap();
        insert_period_result(&conn, period, USER, 4, true, false).unwrap();
        insert_period_result(&conn, period, 20, 4, true, false).unwrap();
        close_current_period(&conn, GUILD).unwrap();

        let mut known = get_known_users(&conn, GUILD).unwrap();
        known.sort_unstable();
        assert_eq!(known, [USER, 11, 20]);

        close_current_season(&conn, GUILD, "2025-03-01T00:00:00Z").unwrap();
        let mut all_time = get_known_users(&conn, GUILD).unwrap();
        all_time.sort_unstable();
        assert_eq!(all_time, [USER, 11, 20, 30]);
    }

    #[test]
    fn backfill_reaching_goal_flips_miss_to_met() {
        let (db, period) = setup(2);
        let conn = db.conn();
        rolled_over_miss(&conn, period, 1, false);
        backfill_log(&conn, GUILD, USER, period, "push", "t").unwrap();
        assert_eq!(result(&conn, period), Some((2, true, false)));
        assert_eq!(totals(&conn), (2, 1, 0));
    }

    #[test]
    fn backfill_requires_sub_goals_before_flipping() {
        let (db, period) = setup(2);
        let conn = db.conn();
        set_user_type_goal(&conn, GUILD, USER, "run", 1).unwrap();
        rolled_over_miss(&conn, period, 1, false);
        backfill_log(&conn, GUILD, USER, period, "push", "t").unwrap();
        assert_eq!(result(&conn, period), Some((2, false, false)));
        backfill_log(&conn, GUILD, USER, period, "run", "t").unwrap();
        assert_eq!(result(&conn, period), Some((3, true, false)));
        assert_eq!(totals(&conn), (3, 1, 0));
    }

    #[test]
    fn backfill_into_loa_week_leaves_goal_stats_alone() {
        let (db, period) = setup(1);
        let conn = db.conn();
        rolled_over_miss(&conn, period, 0, true);
        backfill_log(&conn, GUILD, USER, period, "push", "t").unwrap();
        assert_eq!(result(&conn, period), Some((1, false, true)));
        assert_eq!(totals(&conn), (1, 0, 0));
    }

    #[test]
    fn backfill_into_week_with_no_result_row_counts_it() {
        let (db, period) = setup(2);
        let conn = db.conn();
        backfill_log(&conn, GUILD, USER, period, "push", "t").unwrap();
        assert_eq!(result(&conn, period), Some((1, false, false)));
        assert_eq!(totals(&conn), (1, 0, 1));
        backfill_log(&conn, GUILD, USER, period, "push", "t").unwrap();
        assert_eq!(result(&conn, period), Some((2, true, false)));
        assert_eq!(totals(&conn), (2, 1, 0));
    }

    #[test]
    fn loa_weeks_shown_match_weeks_exempted_for_prod_loas() {
        use crate::util::loa::covered_weeks;
        use crate::util::time::{format_datetime, parse_datetime};
        use chrono::{Duration, TimeZone, Utc};

        let (db, _) = crate::db::testing::configured_guild(&[(1, 3)]);
        let conn = db.conn();

        let first = Utc.with_ymd_and_hms(2026, 4, 26, 12, 0, 0).unwrap();
        let week_starts: Vec<String> = (0..31)
            .map(|i| first + Duration::weeks(i))
            .map(|s| {
                insert_period(
                    &conn,
                    GUILD,
                    &format_datetime(&s),
                    &format_datetime(&(s + Duration::weeks(1))),
                )
                .unwrap();
                format_datetime(&s)
            })
            .collect();

        let prod = [
            (
                1u64,
                2,
                "2026-05-10T12:00:00+00:00",
                vec!["2026-05-10", "2026-05-17"],
            ),
            (
                2,
                4,
                "2026-05-03T12:00:00+00:00",
                vec!["2026-05-03", "2026-05-10", "2026-05-17", "2026-05-24"],
            ),
            (3, 1, "2026-05-10T12:00:00+00:00", vec!["2026-05-10"]),
            (
                4,
                2,
                "2026-08-30T12:00:00+00:00",
                vec!["2026-08-30", "2026-09-06"],
            ),
            (5, 1, "2026-11-08T12:00:00+00:00", vec!["2026-11-08"]),
            (6, 1, "2026-11-08T12:00:00+00:00", vec!["2026-11-08"]),
        ];

        for (user, weeks, start, expected) in prod {
            let start_dt = parse_datetime(start).unwrap();
            let end_dt = start_dt + Duration::weeks(weeks);
            let id = insert_loa_request(
                &conn,
                GUILD,
                user,
                start,
                weeks,
                99,
                start,
                start,
                &format_datetime(&end_dt),
            )
            .unwrap();
            resolve_loa(&conn, id, LoaStatus::Approved).unwrap();

            let shown: Vec<String> = covered_weeks(start_dt, end_dt)
                .iter()
                .map(|(s, _)| s.format("%Y-%m-%d").to_string())
                .collect();
            let exempted: Vec<String> = week_starts
                .iter()
                .filter(|ws| {
                    get_active_loa_for_user(&conn, GUILD, user, ws)
                        .unwrap()
                        .is_some()
                })
                .map(|ws| ws[..10].to_string())
                .collect();

            assert_eq!(
                shown, expected,
                "user {user}: weeks shown in the request message"
            );
            assert_eq!(
                exempted, expected,
                "user {user}: weeks exempted by rollover/summary"
            );
        }
    }

    #[test]
    fn reevaluate_loa_fixes_wrong_exemptions_and_totals_and_is_idempotent() {
        let (db, loa_week) = setup(2);
        let conn = db.conn();
        let next_week =
            insert_period(&conn, GUILD, "2025-06-08T12:00:00Z", "2025-06-15T12:00:00Z").unwrap();
        let id = insert_loa_request(
            &conn,
            GUILD,
            USER,
            "t",
            1,
            99,
            "t",
            "2025-06-01T12:00:00+00:00",
            "2025-06-08T12:00:00+00:00",
        )
        .unwrap();
        resolve_loa(&conn, id, LoaStatus::Approved).unwrap();

        rolled_over_miss(&conn, loa_week, 0, false);
        rolled_over_miss(&conn, next_week, 2, true);
        assert_eq!(totals(&conn), (2, 0, 1));

        let loa_start = "2025-06-01T12:00:00Z";
        let next_start = "2025-06-08T12:00:00Z";
        assert_eq!(
            reevaluate_period_loa(&conn, GUILD, loa_week, loa_start, USER, false, false).unwrap(),
            Some(true)
        );
        assert_eq!(
            reevaluate_period_loa(&conn, GUILD, next_week, next_start, USER, false, true).unwrap(),
            Some(false)
        );
        assert_eq!(result(&conn, loa_week), Some((0, false, true)));
        assert_eq!(result(&conn, next_week), Some((2, true, false)));
        assert_eq!(totals(&conn), (2, 1, 0));

        assert_eq!(
            reevaluate_period_loa(&conn, GUILD, loa_week, loa_start, USER, false, true).unwrap(),
            None
        );
        assert_eq!(
            reevaluate_period_loa(&conn, GUILD, next_week, next_start, USER, true, false).unwrap(),
            None
        );
        assert_eq!(totals(&conn), (2, 1, 0));
    }

    #[test]
    fn reevaluate_fixes_wrong_met_and_is_idempotent() {
        let (db, period) = setup(2);
        let conn = db.conn();
        // Stored as met with achieved counted, but only 1 log exists
        log(&conn, period, "push", 1);
        insert_period_result(&conn, period, USER, 1, true, false).unwrap();
        update_user_totals(&conn, GUILD, USER, 1, 1, 0).unwrap();

        assert!(reevaluate_period_goal(&conn, GUILD, period, USER, true, false).unwrap());
        assert_eq!(result(&conn, period), Some((1, false, false)));
        assert_eq!(totals(&conn), (1, 0, 1));

        assert!(!reevaluate_period_goal(&conn, GUILD, period, USER, false, false).unwrap());
        assert_eq!(totals(&conn), (1, 0, 1));
    }

    #[test]
    fn disputable_postings_table() {
        for (closed, expected) in [(false, &["push"][..]), (true, &["run"][..])] {
            let fx = dispute_fixture(&[USER, 11], &[USER, 11], 555);
            let conn = fx.data.db.conn();
            assert!(get_disputable_postings(&conn, GUILD).unwrap().is_empty());
            assert!(insert_dispute(&conn, &fx.posting, 21, "t", 99, "t").is_err());
            resolve_dispute(&conn, fx.vote.id, DisputeStatus::Kept).unwrap();
            insert_log(
                &conn,
                GUILD,
                USER,
                fx.period,
                "push",
                "2025-06-03T10:00:00Z",
            )
            .unwrap();
            if closed {
                close_current_period(&conn, GUILD).unwrap();
                let new_week =
                    insert_period(&conn, GUILD, "2025-06-08T12:00:00Z", "2025-06-15T12:00:00Z")
                        .unwrap();
                log(&conn, new_week, "run", 1);
            }
            let postings = get_disputable_postings(&conn, GUILD).unwrap();
            let types: Vec<_> = postings
                .iter()
                .map(|p| p.key.activity_type.as_str())
                .collect();
            assert_eq!(types, expected, "closed={closed}");
        }
    }

    #[test]
    fn removal_table() {
        let fx = dispute_fixture(&[USER], &[USER], 555);
        let conn = fx.data.db.conn();
        let period = fx.period;
        update_user_total_goal(&conn, GUILD, USER, 2).unwrap();
        insert_log(&conn, GUILD, USER, period, "push", "2025-06-03T10:00:00Z").unwrap();
        for (at, message) in [(LOGGED_AT, 71), ("2025-06-03T10:00:00Z", 72)] {
            insert_log_message(&conn, message, GUILD, 99, period).unwrap();
            set_log_message(&conn, GUILD, period, "push", at, 99, message).unwrap();
            insert_log_attachment(&conn, message, GUILD, USER, "url", "a.png", at).unwrap();
            upsert_log_reaction(&conn, message, 20, at).unwrap();
        }
        assert!(evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
        let VoteKind::Dispute { key } = &fx.vote.kind else {
            panic!("not a dispute")
        };
        assert_eq!(get_disputed_users(&conn, key).unwrap(), [USER]);
        remove_disputed_logs(&conn, key).unwrap();
        assert_eq!(get_user_period_count(&conn, period, USER).unwrap(), 1);
        assert!(!evaluate_goal_met(&conn, GUILD, USER, period).unwrap());
        let ids = |table: &str| -> Vec<u64> {
            conn.prepare(&format!("SELECT message_id FROM {table}"))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        for table in "gym_log_messages gym_log_attachments gym_log_reactions".split_whitespace() {
            assert_eq!(ids(table), [72], "{table}");
        }
    }
}

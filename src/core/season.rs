use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::rollover::{self, NextPeriod};
use crate::core::{People, Post};
use crate::db::Database;
use crate::db::gym::models::{GuildConfig, Period};
use crate::db::gym::queries;
use crate::util::time::format_datetime;

/// `/gym season new`: closes the current season and starts the next; the current week carries over.
pub fn new(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    now: DateTime<Utc>,
) -> Result<String, Error> {
    if queries::get_guild_config(conn, guild_id)?.is_none() {
        return Err("Gym tracker not set up.".into());
    }

    let now_str = format_datetime(&now);
    let season_count = queries::count_seasons(conn, guild_id)?;

    if season_count == 0 {
        let szn1_id = queries::insert_season(conn, guild_id, "Szn 1", &now_str)?;
        queries::tag_unassigned_periods(conn, guild_id, szn1_id)?;
        queries::close_current_season(conn, guild_id, &now_str)?;

        let szn2_id = queries::insert_season(conn, guild_id, "Szn 2", &now_str)?;
        if let Some(period) = queries::get_current_period(conn, guild_id)? {
            queries::set_period_season(conn, period.id, szn2_id)?;
        }

        tracing::info!(
            "guild={} user={} cmd=season_new szn1_id={} szn2_id={}",
            guild_id,
            user_id,
            szn1_id,
            szn2_id
        );
        Ok("All past history labeled **Szn 1**. **Szn 2** is now active — new weeks will count toward it.".to_string())
    } else {
        let next_num = season_count + 1;
        let next_name = format!("Szn {}", next_num);

        queries::close_current_season(conn, guild_id, &now_str)?;
        let new_id = queries::insert_season(conn, guild_id, &next_name, &now_str)?;

        if let Some(period) = queries::get_current_period(conn, guild_id)? {
            queries::set_period_season(conn, period.id, new_id)?;
        }

        tracing::info!(
            "guild={} user={} cmd=season_new new_season={} id={}",
            guild_id,
            user_id,
            next_name,
            new_id
        );
        Ok(format!(
            "**Szn {}** has ended. **{}** is now active — the current week carries over.",
            season_count, next_name
        ))
    }
}

/// The season `/gym season end` is about to close, and the week it will roll over (if tracking).
pub struct Ending {
    pub name: String,
    pub config: GuildConfig,
    pub period: Option<Period>,
}

/// `/gym season end`, step 1: checks there is a season to end.
pub fn prepare_end(conn: &Connection, guild_id: u64) -> Result<Ending, Error> {
    let config = queries::get_guild_config(conn, guild_id)?.ok_or("Gym tracker not set up.")?;

    let name = match queries::get_current_season(conn, guild_id)? {
        None => return Err("No active season to end.".into()),
        Some(s) => s.name,
    };

    let period = if config.started {
        queries::get_current_period(conn, guild_id)?
    } else {
        None
    };

    Ok(Ending {
        name,
        config,
        period,
    })
}

/// `/gym season end`, step 2: rolls the current week over now, while the season is still open,
/// into an off-season period running to the next rollover.
pub fn final_week(
    db: &Database,
    ending: &Ending,
    people: &People,
    now: DateTime<Utc>,
) -> Result<Vec<Post>, Error> {
    match &ending.period {
        Some(period) => rollover::rollover_period(
            db,
            &ending.config,
            period,
            people,
            now,
            NextPeriod {
                start: Some(now),
                season: Some(None),
            },
        ),
        None => Ok(Vec::new()),
    }
}

/// `/gym season end`, step 3: closes the season and returns the reply.
pub fn close(
    conn: &Connection,
    user_id: u64,
    ending: &Ending,
    now: DateTime<Utc>,
) -> Result<String, Error> {
    let guild_id = ending.config.guild_id;
    queries::close_current_season(conn, guild_id, &format_datetime(&now))?;

    tracing::info!(
        "guild={} user={} cmd=season_end season={}",
        guild_id,
        user_id,
        ending.name
    );
    Ok(format!(
        "**{}** has ended and its final week has been posted. Use `/gym season new` to start the next one.",
        ending.name
    ))
}

/// `/gym season list`.
pub fn list(conn: &Connection, guild_id: u64) -> Result<String, Error> {
    if queries::get_guild_config(conn, guild_id)?.is_none() {
        return Err("Gym tracker not set up.".into());
    }

    let seasons = queries::get_all_seasons(conn, guild_id)?;
    if seasons.is_empty() {
        return Ok(
            "No seasons yet. Use `/gym season new` to label your history and start a new season."
                .to_string(),
        );
    }

    let lines: Vec<String> = seasons
        .iter()
        .map(|s| {
            let start = &s.start_time[..10];
            let end = s.end_time.as_deref().map(|e| &e[..10]).unwrap_or("now");
            let status = if s.is_current { " *(current)*" } else { "" };
            format!("• **{}** — {} to {}{}", s.name, start, end, status)
        })
        .collect();
    Ok(lines.join("\n"))
}

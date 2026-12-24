use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::rollover::{self, NextPeriod};
use crate::core::{People, Post};
use crate::db::Database;
use crate::db::gym::models::{GuildConfig, Period};
use crate::db::gym::queries as q;
use crate::util::time::format_datetime;

pub fn new(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    now: DateTime<Utc>,
) -> Result<String, Error> {
    if q::get_guild_config(conn, guild_id)?.is_none() {
        return Err("Gym tracker not set up.".into());
    }

    let now_str = format_datetime(&now);
    let count = q::count_seasons(conn, guild_id)?;
    if count == 0 {
        let first = q::insert_season(conn, guild_id, "Szn 1", &now_str)?;
        q::tag_unassigned_periods(conn, guild_id, first)?;
    }
    q::close_current_season(conn, guild_id, &now_str)?;
    let previous = format!("Szn {}", count.max(1));
    let next = format!("Szn {}", count.max(1) + 1);
    let new_id = q::insert_season(conn, guild_id, &next, &now_str)?;
    if let Some(period) = q::get_current_period(conn, guild_id)? {
        q::set_period_season(conn, period.id, new_id)?;
    }
    tracing::info!("guild={guild_id} user={user_id} cmd=season_new new_season={next} id={new_id}");
    Ok(if count == 0 {
        format!(
            "All past history labeled **{previous}**. **{next}** is now active — new weeks will count toward it."
        )
    } else {
        format!(
            "**{previous}** has ended. **{next}** is now active — the current week carries over."
        )
    })
}

pub enum FinalWeek {
    None,
    Active(Period),
}

pub struct Ending {
    pub name: String,
    pub config: GuildConfig,
    pub week: FinalWeek,
}

pub fn prepare_end(conn: &Connection, guild_id: u64) -> Result<Ending, Error> {
    let config = q::get_guild_config(conn, guild_id)?.ok_or("Gym tracker not set up.")?;

    let name = q::get_current_season(conn, guild_id)?
        .ok_or("No active season to end.")?
        .name;
    let week = if config.started {
        q::get_current_period(conn, guild_id)?.map_or(FinalWeek::None, FinalWeek::Active)
    } else {
        FinalWeek::None
    };

    Ok(Ending { name, config, week })
}

pub fn final_week(
    db: &Database,
    ending: &Ending,
    people: &People,
    now: DateTime<Utc>,
) -> Result<Vec<Post>, Error> {
    let FinalWeek::Active(period) = &ending.week else {
        return Ok(Vec::new());
    };
    let next = NextPeriod {
        start: rollover::PeriodStart::At(now),
        season: rollover::SeasonAssignment::Unassigned,
    };
    rollover::rollover_period(db, &ending.config, period, people, now, next)
}

pub fn close(
    conn: &Connection,
    user_id: u64,
    ending: &Ending,
    now: DateTime<Utc>,
) -> Result<String, Error> {
    let guild_id = ending.config.guild_id;
    q::close_current_season(conn, guild_id, &format_datetime(&now))?;

    tracing::info!(
        "guild={guild_id} user={user_id} cmd=season_end season={}",
        ending.name
    );
    Ok(format!(
        "**{}** has ended and its final week has been posted. Use `/gym season new` to start the next one.",
        ending.name
    ))
}

pub fn list(conn: &Connection, guild_id: u64) -> Result<String, Error> {
    q::get_guild_config(conn, guild_id)?.ok_or("Gym tracker not set up.")?;
    let seasons = q::get_all_seasons(conn, guild_id)?;
    if seasons.is_empty() {
        return Ok(
            "No seasons yet. Use `/gym season new` to label your history and start a new season."
                .to_string(),
        );
    }

    Ok(seasons
        .iter()
        .map(|s| {
            let end = s.end_time.as_deref().map_or("now", |e| &e[..10]);
            let status = if s.is_current { " *(current)*" } else { "" };
            format!(
                "• **{}** — {} to {}{}",
                s.name,
                &s.start_time[..10],
                end,
                status
            )
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::{self, GUILD, WEEK};
    use crate::util::time::parse_datetime;

    #[test]
    fn first_season_new_labels_history_szn1_and_opens_szn2() {
        let (db, _) = testing::configured_guild(&[(10, 3)]);
        let conn = db.conn();
        let reply = new(&conn, GUILD, 10, parse_datetime(WEEK.0).unwrap()).unwrap();
        assert_eq!(
            reply,
            "All past history labeled **Szn 1**. **Szn 2** is now active — new weeks will count toward it."
        );
        let seasons = q::get_all_seasons(&conn, GUILD).unwrap();
        assert_eq!(seasons.len(), 2);
        assert_eq!(seasons[0].name, "Szn 1");
        assert!(!seasons[0].is_current && seasons[0].end_time.is_some());
        assert_eq!(seasons[1].name, "Szn 2");
        assert!(seasons[1].is_current && seasons[1].end_time.is_none());
    }
}

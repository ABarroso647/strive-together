use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::Post;
use crate::core::reactions::FIRE;
use crate::db::gym::queries as q;
use crate::util::mention::join_comma;
use crate::util::time::format_datetime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeeksAgo(u8);

impl WeeksAgo {
    pub fn new(weeks: i32) -> Result<Self, Error> {
        (1..=12)
            .contains(&weeks)
            .then_some(Self(weeks as u8))
            .ok_or_else(|| "weeks_ago must be a number from 1 to 12.".into())
    }

    pub fn weeks(self) -> usize {
        usize::from(self.0)
    }
}

pub struct Logged {
    pub post: Post,
    pub activity_type: String,
    pub period_id: i64,
    pub logged_at: String,
    pub users: Vec<u64>,
    pub log_ids: Vec<i64>,
}

fn users_to_log(author: u64, others: &[u64]) -> Vec<u64> {
    let mut users = vec![author];
    for id in others {
        if !users.contains(id) {
            users.push(*id);
        }
    }
    users
}

fn skipped_note(invalid: &[u64]) -> Option<String> {
    (!invalid.is_empty()).then(|| format!("(Skipped {} — not in tracker)", join_comma(invalid)))
}

fn prepare(
    conn: &Connection,
    guild_id: u64,
    author: u64,
    others: &[u64],
    activity_type: &str,
) -> Result<(String, Vec<u64>, Vec<u64>), Error> {
    let activity_type = activity_type.trim().to_lowercase();
    let config = q::get_guild_config(conn, guild_id)?.ok_or("Gym tracker not set up.")?;
    if !config.started {
        return Err("Tracking hasn't started yet. An admin needs to run `/gym start`.".into());
    }
    if !q::activity_type_exists(conn, guild_id, &activity_type)? {
        let types = q::get_activity_types(conn, guild_id)?;
        return Err(format!(
            "Activity type '{}' doesn't exist.\nAvailable types: {}",
            activity_type,
            types.join(", ")
        )
        .into());
    }
    let mut valid = Vec::new();
    let mut invalid = Vec::new();
    for id in users_to_log(author, others) {
        if q::user_exists(conn, guild_id, id)? {
            valid.push(id);
        } else {
            invalid.push(id);
        }
    }
    if valid.is_empty() {
        return Err("None of the specified users are in the gym tracker.".into());
    }
    Ok((activity_type, valid, invalid))
}

pub fn log(
    conn: &Connection,
    guild_id: u64,
    author: u64,
    others: &[u64],
    activity_type: &str,
    photo_url: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Logged, Error> {
    let (activity_type, valid_users, invalid_users) =
        prepare(conn, guild_id, author, others, activity_type)?;
    let period = q::get_current_period(conn, guild_id)?
        .ok_or("No active period. An admin needs to run `/gym start`.")?;
    let logged_at = format_datetime(&now);
    let log_ids = valid_users
        .iter()
        .map(|&uid| q::insert_log(conn, guild_id, uid, period.id, &activity_type, &logged_at))
        .collect::<Result<Vec<_>, _>>()?;
    let mut content = format!("💪 **{}** — {}", activity_type, join_comma(&valid_users));
    if let Some(note) = skipped_note(&invalid_users) {
        content.push_str(&format!("\n*{note}*"));
    }
    if let Some(url) = photo_url {
        content.push_str(&format!(" [📷]({url})"));
    }
    Ok(Logged {
        post: Post::text(content).react(FIRE),
        activity_type,
        period_id: period.id,
        logged_at,
        users: valid_users,
        log_ids,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn record_message(
    conn: &Connection,
    guild_id: u64,
    author: u64,
    logged: &Logged,
    channel_id: u64,
    message_id: u64,
    photo: Option<(&str, &str)>,
    now: DateTime<Utc>,
) {
    let _ = q::insert_log_message(conn, message_id, guild_id, channel_id, logged.period_id);
    let Logged {
        period_id,
        activity_type,
        logged_at,
        users,
        ..
    } = logged;
    let _ = q::set_log_message(
        conn,
        guild_id,
        *period_id,
        activity_type,
        logged_at,
        channel_id,
        message_id,
    );
    if let Some((url, filename)) = photo {
        let posted = format_datetime(&now);
        let _ =
            q::insert_log_attachment(conn, message_id, guild_id, author, url, filename, &posted);
    }
    tracing::info!(
        "guild={guild_id} user={author} log activity_type={activity_type} users={users:?} message_id={message_id}"
    );
}

pub fn log_past(
    conn: &Connection,
    guild_id: u64,
    author: u64,
    others: &[u64],
    activity_type: &str,
    weeks_ago: WeeksAgo,
    now: DateTime<Utc>,
) -> Result<String, Error> {
    let (activity_type, valid_users, invalid_users) =
        prepare(conn, guild_id, author, others, activity_type)?;
    let weeks = weeks_ago.weeks();
    let periods = q::get_completed_periods(conn, guild_id, weeks)?;
    let missing = format!(
        "Only {} completed week(s) exist so far — can't log for {weeks} weeks ago.",
        periods.len()
    );
    if periods.len() < weeks {
        return Err(missing.into());
    }
    let period = &periods[0];
    let logged_at = format_datetime(&now);
    for &uid in &valid_users {
        q::backfill_log(conn, guild_id, uid, period.id, &activity_type, &logged_at)?;
    }
    let mut msg = format!(
        "Retroactively logged **{}** for {} — week of {} to {}.",
        activity_type,
        join_comma(&valid_users),
        &period.start_time[..10],
        &period.end_time[..10]
    );
    if let Some(note) = skipped_note(&invalid_users) {
        msg.push_str(&format!("\n{note}"));
    }
    tracing::info!(
        "guild={guild_id} user={author} cmd=log_past activity_type={activity_type} weeks_ago={weeks} users={valid_users:?}"
    );
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::gym::queries as q;
    use crate::db::testing::{self, GUILD, WEEK};
    use crate::util::time::parse_datetime;

    const USER: u64 = 10;

    fn setup() -> (crate::db::Database, i64) {
        let (db, period) = testing::configured_guild(&[(USER, 2)]);
        let conn = db.conn();
        q::initialize_activity_defaults(&conn, GUILD).unwrap();
        q::update_guild_started(&conn, GUILD, true).unwrap();
        drop(conn);
        (db, period)
    }

    #[test]
    fn log_notes_skipped_unregistered_users() {
        let (db, period) = setup();
        let conn = db.conn();
        let logged = log(
            &conn,
            GUILD,
            USER,
            &[999],
            "push",
            None,
            parse_datetime(WEEK.0).unwrap(),
        )
        .unwrap();
        assert!(
            logged
                .post
                .content
                .contains("Skipped <@999> — not in tracker")
        );
        assert_eq!(
            (
                q::get_user_period_count(&conn, period, USER).unwrap(),
                q::get_user_period_count(&conn, period, 999).unwrap()
            ),
            (1, 0)
        );
    }

    #[test]
    fn log_past_targets_requested_week_and_validates_range() {
        assert!(
            WeeksAgo::new(0).is_err() && WeeksAgo::new(-1).is_err() && WeeksAgo::new(13).is_err()
        );
        let (db, first) = setup();
        let conn = db.conn();
        q::close_current_period(&conn, GUILD).unwrap();
        let second =
            q::insert_period(&conn, GUILD, "2025-06-08T12:00:00Z", "2025-06-15T12:00:00Z").unwrap();
        q::close_current_period(&conn, GUILD).unwrap();
        q::insert_period(&conn, GUILD, "2025-06-15T12:00:00Z", "2025-06-22T12:00:00Z").unwrap();
        let now = parse_datetime("2025-06-20T12:00:00Z").unwrap();
        let reply = log_past(
            &conn,
            GUILD,
            USER,
            &[],
            "pull",
            WeeksAgo::new(2).unwrap(),
            now,
        )
        .unwrap();
        assert_eq!(
            (
                q::get_user_period_count(&conn, first, USER).unwrap(),
                q::get_user_period_count(&conn, second, USER).unwrap()
            ),
            (1, 0)
        );
        assert!(reply.contains(&format!("week of {} to {}.", &WEEK.0[..10], &WEEK.1[..10])));
    }
}

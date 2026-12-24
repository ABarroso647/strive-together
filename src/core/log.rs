use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::Post;
use crate::core::reactions::FIRE;
use crate::db::gym::queries as q;
use crate::util::mention::join_comma;
use crate::util::time::format_datetime;

/// Number of completed weeks back to backfill into (1–12).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeeksAgo(u8);

impl WeeksAgo {
    /// Validates that `weeks` is in 1..=12.
    pub fn new(weeks: i32) -> Result<Self, Error> {
        if (1..=12).contains(&weeks) {
            Ok(Self(weeks as u8))
        } else {
            Err("weeks_ago must be a number from 1 to 12.".into())
        }
    }

    /// The week count as `usize`.
    pub fn as_usize(self) -> usize {
        usize::from(self.0)
    }

    /// The week count as `i32`.
    pub fn as_i32(self) -> i32 {
        i32::from(self.0)
    }
}

/// An image the user attached to `/gym log`.
pub struct Photo<'a> {
    /// Attachment URL.
    pub url: &'a str,
    /// Attachment filename.
    pub filename: &'a str,
}

/// A workout written to the current period, plus the reply to post for it.
pub struct Logged {
    /// The log reply post.
    pub post: Post,
    /// Lowercased activity type.
    pub activity_type: String,
    /// Period the logs belong to.
    pub period_id: i64,
    /// Timestamp shared by the inserted logs.
    pub logged_at: String,
    /// Registered users that received a log.
    pub users: Vec<u64>,
    /// Inserted log ids.
    pub log_ids: Vec<i64>,
}

fn users_to_log(author: u64, others: &[u64]) -> Vec<u64> {
    let mut users = vec![author];
    for user_id in others {
        if !users.contains(user_id) {
            users.push(*user_id);
        }
    }
    users
}

fn skipped_note(invalid: &[u64]) -> Option<String> {
    (!invalid.is_empty()).then(|| format!("(Skipped {} — not in tracker)", join_comma(invalid)))
}

fn check_can_log(conn: &Connection, guild_id: u64, activity_type: &str) -> Result<(), Error> {
    let config = match q::get_guild_config(conn, guild_id)? {
        Some(c) => c,
        None => return Err("Gym tracker not set up.".into()),
    };
    if !config.started {
        return Err("Tracking hasn't started yet. An admin needs to run `/gym start`.".into());
    }
    if !q::activity_type_exists(conn, guild_id, activity_type)? {
        let types = q::get_activity_types(conn, guild_id)?;
        return Err(format!(
            "Activity type '{}' doesn't exist.\nAvailable types: {}",
            activity_type,
            types.join(", ")
        )
        .into());
    }
    Ok(())
}

fn split_registered(
    conn: &Connection,
    guild_id: u64,
    users: &[u64],
) -> Result<(Vec<u64>, Vec<u64>), Error> {
    let mut valid_users = Vec::new();
    let mut invalid_users = Vec::new();
    for user_id in users {
        if q::user_exists(conn, guild_id, *user_id)? {
            valid_users.push(*user_id);
        } else {
            invalid_users.push(*user_id);
        }
    }
    if valid_users.is_empty() {
        return Err("None of the specified users are in the gym tracker.".into());
    }
    Ok((valid_users, invalid_users))
}

fn prepare(
    conn: &Connection,
    guild_id: u64,
    author: u64,
    others: &[u64],
    activity_type: &str,
) -> Result<(String, Vec<u64>, Vec<u64>), Error> {
    let activity_type = activity_type.trim().to_lowercase();
    check_can_log(conn, guild_id, &activity_type)?;
    let users = users_to_log(author, others);
    let (valid_users, invalid_users) = split_registered(conn, guild_id, &users)?;
    Ok((activity_type, valid_users, invalid_users))
}

/// `/gym log`: logs `activity_type` for the author and up to two others in the current period.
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
    let period = match q::get_current_period(conn, guild_id)? {
        Some(p) => p,
        None => return Err("No active period. An admin needs to run `/gym start`.".into()),
    };

    let logged_at = format_datetime(&now);
    let mut log_ids = Vec::new();
    for user_id in &valid_users {
        log_ids.push(q::insert_log(
            conn,
            guild_id,
            *user_id,
            period.id,
            &activity_type,
            &logged_at,
        )?);
    }

    let mut content = format!("💪 **{}** — {}", activity_type, join_comma(&valid_users));
    if let Some(note) = skipped_note(&invalid_users) {
        content.push_str(&format!("\n*{}*", note));
    }
    if let Some(url) = photo_url {
        content.push_str(&format!(" [📷]({})", url));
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

/// Links the posted log message (and its photo) to the logs so 🔥 reactions count. Best-effort.
#[allow(clippy::too_many_arguments)]
pub fn record_message(
    conn: &Connection,
    guild_id: u64,
    author: u64,
    logged: &Logged,
    channel_id: u64,
    message_id: u64,
    photo: Option<&Photo>,
    now: DateTime<Utc>,
) {
    let _ = q::insert_log_message(conn, message_id, guild_id, channel_id, logged.period_id);
    let _ = q::set_log_message(
        conn,
        guild_id,
        logged.period_id,
        &logged.activity_type,
        &logged.logged_at,
        channel_id,
        message_id,
    );
    if let Some(photo) = photo {
        let _ = q::insert_log_attachment(
            conn,
            message_id,
            guild_id,
            author,
            photo.url,
            photo.filename,
            &format_datetime(&now),
        );
    }

    tracing::info!(
        "guild={} user={} log activity_type={} users={:?} message_id={}",
        guild_id,
        author,
        logged.activity_type,
        logged.users,
        message_id
    );
}

/// `/gym log_past`: backfills `activity_type` into the week `weeks_ago` weeks back.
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
    let weeks = weeks_ago.as_usize();
    let periods = q::get_completed_periods(conn, guild_id, weeks)?;
    if periods.len() < weeks {
        return Err(format!(
            "Only {} completed week(s) exist so far — can't log for {} weeks ago.",
            periods.len(),
            weeks_ago.as_i32()
        )
        .into());
    }
    let period = &periods[0];
    let period_start = &period.start_time[..10];
    let period_end = &period.end_time[..10];

    let logged_at = format_datetime(&now);
    for user_id in &valid_users {
        q::backfill_log(
            conn,
            guild_id,
            *user_id,
            period.id,
            &activity_type,
            &logged_at,
        )?;
    }

    let mut msg = format!(
        "Retroactively logged **{}** for {} — week of {} to {}.",
        activity_type,
        join_comma(&valid_users),
        period_start,
        period_end
    );
    if let Some(note) = skipped_note(&invalid_users) {
        msg.push_str(&format!("\n{}", note));
    }
    tracing::info!(
        "guild={} user={} cmd=log_past activity_type={} weeks_ago={} users={:?}",
        guild_id,
        author,
        activity_type,
        weeks_ago.as_i32(),
        valid_users
    );
    Ok(msg)
}

use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::Post;
use crate::core::reactions::FIRE;
use crate::db::gym::queries;
use crate::util::time::format_datetime;

/// An image the user attached to `/gym log`.
pub struct Photo<'a> {
    pub url: &'a str,
    pub filename: &'a str,
}

/// A workout written to the current period, plus the reply to post for it.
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
    for user_id in others {
        if !users.contains(user_id) {
            users.push(*user_id);
        }
    }
    users
}

fn mentions(user_ids: &[u64]) -> String {
    user_ids
        .iter()
        .map(|id| format!("<@{}>", id))
        .collect::<Vec<_>>()
        .join(", ")
}

fn check_can_log(conn: &Connection, guild_id: u64, activity_type: &str) -> Result<(), Error> {
    let config = match queries::get_guild_config(conn, guild_id)? {
        Some(c) => c,
        None => return Err("Gym tracker not set up.".into()),
    };
    if !config.started {
        return Err("Tracking hasn't started yet. An admin needs to run `/gym start`.".into());
    }
    if !queries::activity_type_exists(conn, guild_id, activity_type)? {
        let types = queries::get_activity_types(conn, guild_id)?;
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
        if queries::user_exists(conn, guild_id, *user_id)? {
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
    let activity_type = activity_type.trim().to_lowercase();
    let users = users_to_log(author, others);

    check_can_log(conn, guild_id, &activity_type)?;
    let period = match queries::get_current_period(conn, guild_id)? {
        Some(p) => p,
        None => return Err("No active period. An admin needs to run `/gym start`.".into()),
    };
    let (valid_users, invalid_users) = split_registered(conn, guild_id, &users)?;

    let logged_at = format_datetime(&now);
    let mut log_ids = Vec::new();
    for user_id in &valid_users {
        log_ids.push(queries::insert_log(
            conn,
            guild_id,
            *user_id,
            period.id,
            &activity_type,
            &logged_at,
        )?);
    }

    let mut content = format!("💪 **{}** — {}", activity_type, mentions(&valid_users));
    if !invalid_users.is_empty() {
        content.push_str(&format!(
            "\n*(Skipped {} — not in tracker)*",
            mentions(&invalid_users)
        ));
    }
    if let Some(url) = photo_url {
        content.push_str(&format!(" [📷]({})", url));
    }

    Ok(Logged {
        post: Post {
            content,
            files: Vec::new(),
            react_with: vec![FIRE.to_string()],
        },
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
    let _ = queries::insert_log_message(conn, message_id, guild_id, channel_id, logged.period_id);
    let _ = queries::set_log_message(
        conn,
        guild_id,
        logged.period_id,
        &logged.activity_type,
        &logged.logged_at,
        channel_id,
        message_id,
    );
    if let Some(photo) = photo {
        let _ = queries::insert_log_attachment(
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
    weeks_ago: i32,
    now: DateTime<Utc>,
) -> Result<String, Error> {
    let activity_type = activity_type.trim().to_lowercase();
    let users = users_to_log(author, others);

    check_can_log(conn, guild_id, &activity_type)?;

    let periods = queries::get_completed_periods(conn, guild_id, weeks_ago as usize)?;
    if (periods.len() as i32) < weeks_ago {
        return Err(format!(
            "Only {} completed week(s) exist so far — can't log for {} weeks ago.",
            periods.len(),
            weeks_ago
        )
        .into());
    }
    let period = &periods[0];
    let period_start = &period.start_time[..10];
    let period_end = &period.end_time[..10];

    let (valid_users, invalid_users) = split_registered(conn, guild_id, &users)?;

    let logged_at = format_datetime(&now);
    for user_id in &valid_users {
        queries::backfill_log(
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
        mentions(&valid_users),
        period_start,
        period_end
    );
    if !invalid_users.is_empty() {
        msg.push_str(&format!(
            "\n(Skipped {} — not in tracker)",
            mentions(&invalid_users)
        ));
    }
    tracing::info!(
        "guild={} user={} cmd=log_past activity_type={} weeks_ago={} users={:?}",
        guild_id,
        author,
        activity_type,
        weeks_ago,
        valid_users
    );
    Ok(msg)
}

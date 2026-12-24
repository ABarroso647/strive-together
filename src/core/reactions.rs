use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::db::gym::queries;
use crate::util::time::format_datetime;

/// The only emoji that counts on log posts.
pub const FIRE: &str = "🔥";

fn is_log_fire(conn: &Connection, message_id: u64, emoji: &str) -> Result<bool, rusqlite::Error> {
    Ok(emoji == FIRE && queries::get_log_message_guild(conn, message_id)?.is_some())
}

/// Records `emoji` from `user_id` on a message. Only 🔥 on a log post counts; returns whether it was recorded.
pub fn add(
    conn: &Connection,
    message_id: u64,
    user_id: u64,
    emoji: &str,
    now: DateTime<Utc>,
) -> Result<bool, rusqlite::Error> {
    if !is_log_fire(conn, message_id, emoji)? {
        return Ok(false);
    }
    queries::upsert_log_reaction(conn, message_id, user_id, &format_datetime(&now))?;
    tracing::debug!(
        "🔥 reaction recorded: message={} user={}",
        message_id,
        user_id
    );
    Ok(true)
}

/// Removes a recorded 🔥 from `user_id`; returns whether the message is a log post.
pub fn remove(
    conn: &Connection,
    message_id: u64,
    user_id: u64,
    emoji: &str,
) -> Result<bool, rusqlite::Error> {
    if !is_log_fire(conn, message_id, emoji)? {
        return Ok(false);
    }
    queries::remove_log_reaction(conn, message_id, user_id)?;
    tracing::debug!(
        "🔥 reaction removed: message={} user={}",
        message_id,
        user_id
    );
    Ok(true)
}

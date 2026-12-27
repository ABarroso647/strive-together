use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::db::gym::queries;
use crate::util::time::format_datetime;

pub const FIRE: &str = "🔥";

fn is_log_fire(conn: &Connection, id: u64, emoji: &str) -> Result<bool, rusqlite::Error> {
    Ok(emoji == FIRE && queries::get_log_message_guild(conn, id)?.is_some())
}

pub fn add(
    conn: &Connection,
    id: u64,
    uid: u64,
    emoji: &str,
    now: DateTime<Utc>,
) -> Result<bool, rusqlite::Error> {
    if !is_log_fire(conn, id, emoji)? {
        return Ok(false);
    }
    queries::upsert_log_reaction(conn, id, uid, &format_datetime(&now))?;
    tracing::debug!("🔥 reaction recorded: message={id} user={uid}");
    Ok(true)
}

pub fn remove(conn: &Connection, id: u64, uid: u64, emoji: &str) -> Result<bool, rusqlite::Error> {
    if !is_log_fire(conn, id, emoji)? {
        return Ok(false);
    }
    queries::remove_log_reaction(conn, id, uid)?;
    tracing::debug!("🔥 reaction removed: message={id} user={uid}");
    Ok(true)
}

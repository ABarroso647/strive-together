use rusqlite::Connection;

use crate::Error;
use crate::db::gym::models::VoteTable;
use crate::db::gym::queries as q;

/// How long a leave or dispute vote stays open without an early decision.
pub const VOTE_HOURS: i64 = 24;
/// Bot reactions added to every vote post.
pub const VOTE_EMOJIS: [&str; 2] = ["✅", "❌"];

/// Store the posted vote message id on a pending vote row.
pub fn record_message(
    conn: &Connection,
    table: VoteTable,
    id: i64,
    message_id: u64,
) -> Result<(), Error> {
    q::set_vote_message(conn, table, id, message_id)?;
    Ok(())
}

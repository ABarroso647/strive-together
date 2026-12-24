// Database modules - one per tracker type
pub mod gym;

use rusqlite::Connection;
use std::path::Path;
use std::sync::Mutex;

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    /// Open or create the database at the given path
    pub fn new<P: AsRef<Path>>(path: P) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;

        // Enable foreign keys
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;

        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Initialize all tracker schemas and run migrations
    pub fn init_schema(&self) -> Result<(), rusqlite::Error> {
        let conn = self.conn.lock().unwrap();

        // Initialize gym tracker schema
        conn.execute_batch(gym::schema::SCHEMA)?;

        // Run migrations (errors silently ignored — handles already-applied migrations)
        for migration in gym::schema::MIGRATIONS {
            if let Err(e) = conn.execute_batch(migration) {
                tracing::debug!(
                    "Migration skipped (already applied?): {} — {}",
                    migration,
                    e
                );
            }
        }

        // Future: Initialize other tracker schemas here
        // conn.execute_batch(calories::schema::SCHEMA)?;

        Ok(())
    }

    /// Get a lock on the connection for queries
    pub fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap()
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::Database;
    use crate::db::gym::models::{LoaRequest, LogDispute, Posting};
    use crate::db::gym::queries as q;
    use rusqlite::Connection;

    pub(crate) const GUILD: u64 = 1;
    pub(crate) const WEEK: (&str, &str) = ("2025-06-01T12:00:00Z", "2025-06-08T12:00:00Z");
    pub(crate) const LOGGED_AT: &str = "2025-06-02T10:00:00Z";
    pub(crate) const VOTE_ENDS_AT: &str = "2025-06-03T10:00:00Z";

    pub(crate) fn guild_with_users(count: u64) -> (Database, i64) {
        let db = Database::new(":memory:").unwrap();
        db.init_schema().unwrap();
        let conn = db.conn();
        for user in 1..=count {
            q::insert_user(&conn, GUILD, user, 3).unwrap();
        }
        let period = q::insert_period(&conn, GUILD, WEEK.0, WEEK.1).unwrap();
        drop(conn);
        (db, period)
    }

    pub(crate) fn configured_guild(users: &[(u64, i32)]) -> (Database, i64) {
        let db = Database::new(":memory:").unwrap();
        db.init_schema().unwrap();
        let conn = db.conn();
        q::insert_guild_config(&conn, GUILD, 99).unwrap();
        for &(user, goal) in users {
            q::insert_user(&conn, GUILD, user, goal).unwrap();
        }
        let period = q::insert_period(&conn, GUILD, WEEK.0, WEEK.1).unwrap();
        drop(conn);
        (db, period)
    }

    pub(crate) fn open_dispute(
        conn: &Connection,
        posting: &Posting,
        message_id: u64,
    ) -> LogDispute {
        let id = q::insert_dispute(conn, posting, 20, LOGGED_AT, 99, VOTE_ENDS_AT).unwrap();
        q::set_dispute_vote_message(conn, id, message_id).unwrap();
        q::get_dispute_by_vote_message(conn, message_id)
            .unwrap()
            .unwrap()
    }

    pub(crate) fn open_leave_request(
        conn: &Connection,
        user_id: u64,
        message_id: u64,
    ) -> LoaRequest {
        let id = q::insert_loa_request(
            conn,
            GUILD,
            user_id,
            LOGGED_AT,
            1,
            99,
            VOTE_ENDS_AT,
            WEEK.0,
            WEEK.1,
        )
        .unwrap();
        q::set_loa_vote_message(conn, id, message_id).unwrap();
        q::get_loa_by_vote_message(conn, message_id)
            .unwrap()
            .unwrap()
    }
}

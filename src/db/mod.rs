// Database modules - one per tracker type
pub mod gym;

use rusqlite::Connection;
use std::path::Path;
use std::sync::Mutex;

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    fn from_connection(conn: Connection) -> Result<Self, rusqlite::Error> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Open or create the database at the given path
    pub fn new<P: AsRef<Path>>(path: P) -> Result<Self, rusqlite::Error> {
        Self::from_connection(Connection::open(path)?)
    }

    /// Open an in-memory database with the schema applied
    pub fn open_in_memory() -> Result<Self, rusqlite::Error> {
        let db = Self::from_connection(Connection::open_in_memory()?)?;
        db.init_schema()?;
        Ok(db)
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
    use crate::Data;
    use crate::db::gym::models::{Posting, VoteRecord, VoteTable};
    use crate::db::gym::queries as q;
    use rusqlite::Connection;

    pub(crate) const GUILD: u64 = 1;
    pub(crate) const CHANNEL: u64 = 99;
    pub(crate) const WEEK: (&str, &str) = ("2025-06-01T12:00:00Z", "2025-06-08T12:00:00Z");
    pub(crate) const LOGGED_AT: &str = "2025-06-02T10:00:00Z";
    pub(crate) const VOTE_ENDS_AT: &str = "2025-06-03T10:00:00Z";

    pub(crate) struct VoteFixture {
        pub data: Data,
        pub period: i64,
        pub posting: Posting,
        pub vote: VoteRecord,
    }

    pub(crate) fn configured_guild(users: &[(u64, i32)]) -> (Database, i64) {
        let db = Database::new(":memory:").unwrap();
        db.init_schema().unwrap();
        let conn = db.conn();
        q::insert_guild_config(&conn, GUILD, CHANNEL).unwrap();
        for &(user, goal) in users {
            q::insert_user(&conn, GUILD, user, goal).unwrap();
        }
        let period = q::insert_period(&conn, GUILD, WEEK.0, WEEK.1).unwrap();
        drop(conn);
        (db, period)
    }

    fn vote_fixture(
        users: &[u64],
        logged: &[u64],
        target: u64,
        table: VoteTable,
        message_id: u64,
    ) -> VoteFixture {
        let specs = users.iter().map(|&user| (user, 3)).collect::<Vec<_>>();
        let (db, period) = configured_guild(&specs);
        let conn = db.conn();
        for &user in logged {
            q::insert_log(&conn, GUILD, user, period, "push", LOGGED_AT).unwrap();
        }
        let posting = q::get_disputable_postings(&conn, GUILD).unwrap().remove(0);
        let vote = match table {
            VoteTable::Loa => open_leave_request(&conn, target, message_id),
            VoteTable::Dispute => open_dispute(&conn, &posting, message_id),
        };
        drop(conn);
        VoteFixture {
            data: Data::new(db),
            period,
            posting,
            vote,
        }
    }

    pub(crate) fn dispute_fixture(users: &[u64], logged: &[u64], message_id: u64) -> VoteFixture {
        vote_fixture(users, logged, 20, VoteTable::Dispute, message_id)
    }

    pub(crate) fn loa_fixture(users: &[u64], requester: u64, message_id: u64) -> VoteFixture {
        vote_fixture(users, &users[..1], requester, VoteTable::Loa, message_id)
    }

    fn pending(conn: &Connection, table: VoteTable, id: i64, message_id: u64) -> VoteRecord {
        q::set_vote_message(conn, table, id, message_id).unwrap();
        q::get_pending_vote_by_message(conn, message_id)
            .unwrap()
            .unwrap()
    }

    pub(crate) fn open_dispute(
        conn: &Connection,
        posting: &Posting,
        message_id: u64,
    ) -> VoteRecord {
        let id = q::insert_dispute(conn, posting, 20, LOGGED_AT, CHANNEL, VOTE_ENDS_AT).unwrap();
        pending(conn, VoteTable::Dispute, id, message_id)
    }

    pub(crate) fn open_leave_request(
        conn: &Connection,
        user_id: u64,
        message_id: u64,
    ) -> VoteRecord {
        let id = q::insert_loa_request(
            conn,
            GUILD,
            user_id,
            LOGGED_AT,
            1,
            CHANNEL,
            VOTE_ENDS_AT,
            WEEK.0,
            WEEK.1,
        )
        .unwrap();
        pending(conn, VoteTable::Loa, id, message_id)
    }

    pub(crate) fn status(data: &Data, table: &str, id: i64) -> String {
        let sql = format!("SELECT status FROM {table} WHERE id = ?");
        data.db.conn().query_row(&sql, [id], |r| r.get(0)).unwrap()
    }
}

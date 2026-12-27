pub mod commands;
pub mod core;
pub mod db;
pub mod images;
#[cfg(feature = "sim")]
pub mod sim;
pub mod tasks;
pub mod util;

/// Shared bot state passed to command and task handlers.
pub struct Data {
    /// SQLite database connection handle.
    pub db: db::Database,
    pub clock: util::clock::Clock,
}

impl Data {
    /// Bot state reading the system clock.
    pub fn new(db: db::Database) -> Self {
        Self {
            db,
            clock: util::clock::Clock::System,
        }
    }
}

impl std::fmt::Debug for Data {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Data").field("db", &"Database").finish()
    }
}

/// Bot error type; internal database errors are distinguished from user-facing messages.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

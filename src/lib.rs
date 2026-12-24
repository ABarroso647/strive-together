pub mod commands;
pub mod core;
pub mod db;
pub mod images;
#[cfg(feature = "sim")]
pub mod sim;
pub mod tasks;
pub mod util;

pub struct Data {
    pub db: db::Database,
}

impl std::fmt::Debug for Data {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Data").field("db", &"Database").finish()
    }
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;

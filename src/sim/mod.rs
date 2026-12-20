pub mod seed;

use chrono::{DateTime, Utc};

use crate::core::Post;

#[derive(Debug, Clone, PartialEq)]
pub enum Author {
    Bot,
    User(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Command {
        user: String,
        line: String,
    },
    Post {
        id: usize,
        author: Author,
        post: Post,
    },
    Reaction {
        user: String,
        emoji: String,
        post_id: usize,
        added: bool,
    },
    Ephemeral {
        user: String,
        text: String,
    },
    Clock(DateTime<Utc>),
}

pub trait Driver {
    fn users(&self) -> Vec<String>;
    fn now(&self) -> DateTime<Utc>;
    fn history(&self) -> &[Event];
    /// Display name for a registered user id, "gym-tracker" for the sim's channel id.
    fn mention(&self, id: u64) -> Option<String>;
    fn run_line(&mut self, user: &str, line: &str) -> Vec<Event>;
}

pub struct Scenario {
    pub name: &'static str,
    pub about: &'static str,
    pub build: fn() -> Box<dyn Driver>,
}

pub fn scenarios() -> Vec<Scenario> {
    Vec::new()
}

pub mod command;
pub mod dispute;
pub mod loa;
pub mod log;
pub mod people;
pub mod post;
pub mod reactions;
pub mod respond;
pub mod rollover;
pub mod season;
pub mod vote;

pub use people::{People, Person};
pub use post::{File, FileKind, Post};

use crate::Error;

/// Reply shown when an internal database error occurs.
pub const INTERNAL_ERROR_MESSAGE: &str = "Something went wrong on our end. Please try again, or let an admin know if it keeps happening.";

/// Database failures are internal; every other error is a message meant for the user.
pub fn is_internal(error: &Error) -> bool {
    error.downcast_ref::<rusqlite::Error>().is_some()
}

/// The ephemeral reply shown to the user when a command fails.
pub fn error_message(error: &Error) -> String {
    if is_internal(error) {
        INTERNAL_ERROR_MESSAGE.to_string()
    } else {
        error.to_string()
    }
}

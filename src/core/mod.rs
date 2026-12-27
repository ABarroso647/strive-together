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
pub mod wrapped;

pub use people::{People, Person};
pub use post::{File, FileKind, Post};

use crate::Error;
use respond::Visibility;
use tracing::Level;

/// Reply shown when an internal database error occurs.
pub const INTERNAL_ERROR_MESSAGE: &str = "Something went wrong on our end. Please try again, or let an admin know if it keeps happening.";

/// Reply shown when a user runs a command they lack the permissions for.
pub const MISSING_PERMISSIONS_MESSAGE: &str = "You're lacking permissions for this command.";

/// The error for a user running a command they lack the permissions for; its [`Display`] is
/// [`MISSING_PERMISSIONS_MESSAGE`], so [`failure`] answers it like any user error.
///
/// [`Display`]: std::fmt::Display
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MissingPermissions;

impl std::fmt::Display for MissingPermissions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(MISSING_PERMISSIONS_MESSAGE)
    }
}

impl std::error::Error for MissingPermissions {}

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

/// How a failed command answers its user, and the level its error is logged at.
pub struct Failure {
    pub reply: String,
    pub visibility: Visibility,
    pub level: Level,
}

pub fn failure(error: &Error) -> Failure {
    Failure {
        reply: error_message(error),
        visibility: Visibility::Ephemeral,
        level: if is_internal(error) {
            Level::ERROR
        } else {
            Level::DEBUG
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_answer_privately_and_log_internal_errors_loudly() {
        let user: Error = "That workout isn't from this week.".into();
        let internal: Error = rusqlite::Error::InvalidQuery.into();
        let missing: Error = MissingPermissions.into();
        let cases = [
            (&user, user.to_string(), Level::DEBUG),
            (&internal, INTERNAL_ERROR_MESSAGE.to_string(), Level::ERROR),
            (
                &missing,
                MISSING_PERMISSIONS_MESSAGE.to_string(),
                Level::DEBUG,
            ),
        ];
        for (error, reply, level) in cases {
            let failure = failure(error);
            assert_eq!(failure.reply, reply);
            assert_eq!(failure.visibility, Visibility::Ephemeral);
            assert_eq!(failure.level, level);
        }
    }
}

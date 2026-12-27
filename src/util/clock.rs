use chrono::{DateTime, Utc};
#[cfg(feature = "sim")]
use chrono::TimeDelta;

/// Where the bot reads the current time.
#[derive(Debug, Clone, Copy, Default)]
pub enum Clock {
    #[default]
    System,
    /// `start` plus the tokio time elapsed since `at`, so proofs move it with `tokio::time::advance`
    /// and the bot's sleeps and its notion of "now" stay in step.
    #[cfg(feature = "sim")]
    Tokio {
        start: DateTime<Utc>,
        at: tokio::time::Instant,
    },
}

impl Clock {
    #[cfg(feature = "sim")]
    pub fn tokio(start: DateTime<Utc>) -> Self {
        Self::Tokio {
            start,
            at: tokio::time::Instant::now(),
        }
    }

    pub fn now(&self) -> DateTime<Utc> {
        match self {
            Self::System => Utc::now(),
            #[cfg(feature = "sim")]
            Self::Tokio { start, at } => {
                *start + TimeDelta::from_std(at.elapsed()).unwrap_or(TimeDelta::MAX)
            }
        }
    }
}

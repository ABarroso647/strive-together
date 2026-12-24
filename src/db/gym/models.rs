// Gym tracker data models

#[derive(Debug, Clone)]
pub struct GuildConfig {
    pub guild_id: u64,
    pub channel_id: u64,
    pub default_goal: i32,
    pub started: bool,
    /// Hour of day (0–23 UTC) on Sunday when the week rolls over
    pub rollover_hour: u32,
}

#[derive(Debug, Clone)]
pub struct Period {
    pub id: i64,
    pub start_time: String,
    pub end_time: String,
}

#[derive(Debug, Clone)]
pub struct UserGoalConfig {
    pub total_goal: i32,
}

#[derive(Debug, Clone)]
pub struct Season {
    pub id: i64,
    pub name: String, // "Szn 1", "Szn 2", …
    pub start_time: String,
    pub end_time: Option<String>,
    pub is_current: bool,
}

macro_rules! status_enum {
    ($name:ident { $($variant:ident => $s:literal),+ }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }
        impl $name { pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $s),+ } } }
    };
}
status_enum!(LoaStatus { Pending => "pending", Approved => "approved", Denied => "denied" });
status_enum!(DisputeStatus { Pending => "pending", Removed => "removed", Kept => "kept" });

#[derive(Debug, Clone)]
pub struct LoaWindow {
    pub start: String,
    pub end: String,
}

#[derive(Debug, Clone)]
pub enum VoteKind {
    Loa {
        user_id: u64,
        weeks: i64,
        window: Option<LoaWindow>,
    },
    Dispute {
        key: PostingKey,
    },
}

#[derive(Debug, Clone)]
pub struct VoteRecord {
    pub id: i64,
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: Option<u64>,
    pub kind: VoteKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageRef {
    pub channel_id: u64,
    pub message_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoteTable {
    Loa,
    Dispute,
}

impl VoteTable {
    pub fn name(self) -> &'static str {
        match self {
            Self::Loa => "gym_loa_requests",
            Self::Dispute => "gym_log_disputes",
        }
    }
    pub fn pending_status(self) -> &'static str {
        match self {
            Self::Loa => LoaStatus::Pending.as_str(),
            Self::Dispute => DisputeStatus::Pending.as_str(),
        }
    }
    pub fn select(self) -> &'static str {
        match self {
            Self::Loa => {
                "SELECT id, guild_id, vote_message_id, vote_channel_id, user_id, weeks, loa_start, loa_end FROM gym_loa_requests"
            }
            Self::Dispute => {
                "SELECT id, guild_id, vote_message_id, vote_channel_id, period_id, activity_type, logged_at FROM gym_log_disputes"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostingKey {
    pub guild_id: u64,
    pub period_id: i64,
    pub activity_type: String,
    pub logged_at: String,
}

#[derive(Debug, Clone)]
pub struct Posting {
    pub log_id: i64,
    pub key: PostingKey,
    pub message: Option<MessageRef>,
    pub user_ids: Vec<u64>,
}

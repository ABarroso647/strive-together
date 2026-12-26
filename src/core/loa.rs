use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::Post;
use crate::core::respond::{Button, ButtonStyle, Prompt};
use crate::core::vote::{VOTE_EMOJIS, VOTE_HOURS};
use crate::db::gym::models::VoteTable;
use crate::db::gym::queries;
use crate::util::loa;
use crate::util::mention::join_comma;
use crate::util::time::{format_datetime, format_utc_short};

pub struct Request {
    pub guild_id: u64,
    pub user_id: u64,
    pub channel_id: u64,
    pub loa_start: DateTime<Utc>,
    pub rollover_day: Option<NaiveDate>,
    pub voters: Vec<u64>,
}

pub const CONFIRM: &str = "loa_confirm";
pub const CONFIRM_EXTRA: &str = "loa_confirm_extra";
pub const CANCEL: &str = "loa_cancel";
pub const POST_VOTE_LABEL: &str = "Post Vote";
pub const CANCEL_LABEL: &str = "Cancel";
pub const PROMPT_TIMEOUT_SECS: u64 = 60;
/// What an unanswered prompt turns into once it times out.
pub const TIMED_OUT: &str = "LOA request timed out.";
/// How long the request form stays open; under the interaction token's 15 minutes, so the
/// cancellation notice can still be sent.
pub const MODAL_TIMEOUT_SECS: u64 = 10 * 60;
/// The notice once the request form closes without being submitted.
pub const MODAL_CANCELLED: &str = "LOA request cancelled.";

/// A request waiting on the requester's click on its prompt.
pub struct Asked {
    pub request: Request,
    pub weeks: i32,
    pub prompt: Prompt,
}

fn button(id: &'static str, label: impl Into<String>, style: ButtonStyle) -> Button {
    Button {
        id,
        label: label.into(),
        style,
    }
}

pub struct VoteDraft {
    pub weeks: i32,
    pub requested_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub loa_start: DateTime<Utc>,
    pub loa_end: DateTime<Utc>,
    pub post: Post,
}

pub fn parse_weeks(raw: &str) -> Result<i32, Error> {
    let weeks = raw
        .trim()
        .parse::<i32>()
        .map_err(|_| "Invalid number of weeks — must be a whole number between 1 and 12.")?;
    validate_weeks(weeks)?;
    Ok(weeks)
}

fn validate_weeks(weeks: i32) -> Result<(), Error> {
    if !(1..=12).contains(&weeks) {
        return Err("Invalid number of weeks — must be a whole number between 1 and 12.".into());
    }
    Ok(())
}

pub fn weeks_label(n: i32) -> String {
    if n == 1 {
        "1 week".to_string()
    } else {
        format!("{n} weeks")
    }
}

fn preview(loa_start: DateTime<Utc>, weeks: i32) -> Vec<String> {
    loa::covered_weeks(loa_start, loa::loa_end(loa_start, weeks as i64))
        .iter()
        .enumerate()
        .map(|(i, (s, e))| {
            format!(
                "Week {}: {} → {}",
                i + 1,
                format_utc_short(s),
                format_utc_short(e)
            )
        })
        .collect()
}

/// Validate an LOA request against the tracker and compute its argument window.
pub fn request(
    conn: &Connection,
    guild_id: u64,
    user_id: u64,
    weeks: i32,
    start_date: Option<&str>,
) -> Result<Request, Error> {
    validate_weeks(weeks)?;
    let users = queries::get_users(conn, guild_id)?;
    if !users.contains(&user_id) {
        return Err("You're not tracked in this guild's gym tracker.".into());
    }
    let config = queries::get_guild_config(conn, guild_id)?.ok_or("Gym tracker not set up.")?;
    if queries::get_pending_loa_for_user(conn, guild_id, user_id)?.is_some() {
        return Err("You already have a pending LOA request.".into());
    }
    let period = queries::get_current_period(conn, guild_id)?
        .ok_or("No active tracking period. Ask an admin to run `/gym start`.")?;
    let period_start = crate::util::time::parse_datetime(&period.start_time)?;
    let voters = queries::get_eligible_voters(conn, guild_id, &[user_id])?;

    let start_date = start_date.map(str::trim).filter(|s| !s.is_empty());
    let requested_date = match start_date {
        None => None,
        Some(s) => Some(
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map_err(|_| "Invalid start date — use YYYY-MM-DD format (e.g. 2025-06-01).")?,
        ),
    };
    let loa_start = match requested_date {
        None => period_start,
        Some(nd) => {
            let requested = Utc.from_utc_datetime(&nd.and_hms_opt(0, 0, 0).unwrap());
            let days_diff = (requested - period_start).num_days().max(0);
            period_start + Duration::weeks(days_diff / 7)
        }
    };
    let rollover_day = requested_date.filter(|d| weeks < 12 && loa::is_rollover_day(loa_start, *d));
    Ok(Request {
        guild_id,
        user_id,
        channel_id: config.channel_id,
        loa_start,
        rollover_day,
        voters,
    })
}

impl Request {
    pub fn prompt(&self, weeks: i32) -> Prompt {
        let cancel = button(CANCEL, CANCEL_LABEL, ButtonStyle::Secondary);
        let (content, buttons) = match self.rollover_day {
            None => (
                format!(
                    "**{} LOA** — this will pause your goal tracking for:\n{}\nPost vote to <#{}>?",
                    weeks_label(weeks),
                    preview(self.loa_start, weeks).join("\n"),
                    self.channel_id,
                ),
                vec![
                    button(CONFIRM, POST_VOTE_LABEL, ButtonStyle::Success),
                    cancel,
                ],
            ),
            Some(_) => {
                let mut lines = preview(self.loa_start, weeks + 1);
                if let Some(last) = lines.last_mut() {
                    last.push_str(&format!(" _(only with {})_", weeks_label(weeks + 1)));
                }
                (
                    format!(
                        "📅 **{} is the weekly rollover**, so your start date falls in two weeks.\n{}\nPost vote to <#{}>?",
                        format_utc_short(&loa::week_end(self.loa_start)),
                        lines.join("\n"),
                        self.channel_id,
                    ),
                    vec![
                        button(CONFIRM_EXTRA, weeks_label(weeks + 1), ButtonStyle::Success),
                        button(
                            CONFIRM,
                            format!("Just {}", weeks_label(weeks)),
                            ButtonStyle::Primary,
                        ),
                        cancel,
                    ],
                )
            }
        };
        Prompt {
            content,
            buttons,
            user_id: self.user_id,
            timeout_secs: PROMPT_TIMEOUT_SECS,
            timed_out: TIMED_OUT,
        }
    }

    pub fn vote(&self, weeks: i32, now: DateTime<Utc>) -> Result<VoteDraft, Error> {
        validate_weeks(weeks)?;
        let loa_end = loa::loa_end(self.loa_start, weeks as i64);
        let periods_preview = preview(self.loa_start, weeks).join("\n");
        let vote_ends_at = now + Duration::hours(VOTE_HOURS);
        let content = format!(
            "{}\n🏖️ **Leave of Absence Request**\n<@{}> is requesting a \
            leave **from {} to {}**.\
            \nThis covers {} periods as follows:\
            \n{}\
            \nThey can still log workouts, but missed-goal weeks won't count against them.\
            \n\nReact ✅ to **approve** or ❌ to **deny** — closes when a majority of the \
            {} eligible member(s) agree, or <t:{}:R>.",
            join_comma(&self.voters),
            self.user_id,
            format_utc_short(&self.loa_start),
            format_utc_short(&loa_end),
            weeks,
            periods_preview,
            self.voters.len(),
            vote_ends_at.timestamp()
        );
        let mut post = Post::text(content);
        post.react_with = VOTE_EMOJIS
            .iter()
            .map(|emoji| (*emoji).to_string())
            .collect();
        Ok(VoteDraft {
            weeks,
            requested_at: now,
            ends_at: vote_ends_at,
            loa_start: self.loa_start,
            loa_end,
            post,
        })
    }
}

/// Persist an LOA request and bind its vote post message id.
pub fn open(
    conn: &Connection,
    request: &Request,
    draft: &VoteDraft,
    vote_message_id: u64,
) -> Result<i64, Error> {
    let id = queries::insert_loa_request(
        conn,
        request.guild_id,
        request.user_id,
        &format_datetime(&draft.requested_at),
        i64::from(draft.weeks),
        request.channel_id,
        &format_datetime(&draft.ends_at),
        &format_datetime(&draft.loa_start),
        &format_datetime(&draft.loa_end),
    )?;
    queries::set_vote_message(conn, VoteTable::Loa, id, vote_message_id)?;
    Ok(id)
}

use chrono::{DateTime, Duration, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::Post;
use crate::core::vote::{VOTE_EMOJIS, VOTE_HOURS};
use crate::db::gym::queries;
use crate::util::mention::{join_comma, mention};
use crate::util::time::{format_datetime, parse_datetime};

pub struct Opened {
    pub id: i64,
    pub channel_id: u64,
    pub post: Post,
    pub activity_type: String,
    pub users: Vec<u64>,
}

pub fn deadline(
    now: DateTime<Utc>,
    week_end: DateTime<Utc>,
) -> Result<DateTime<Utc>, &'static str> {
    if now >= week_end {
        return Err("This week has ended, so its workouts can't be disputed anymore.");
    }
    Ok((now + Duration::hours(VOTE_HOURS)).min(week_end))
}

/// The disputer's ephemeral reply once the vote is up.
pub fn vote_posted(link: &str) -> String {
    format!("Vote posted: {link}")
}

/// Validate and open a dispute vote for the workout logged as `log_id`.
pub fn open(
    conn: &Connection,
    guild_id: u64,
    author_id: u64,
    log_id: i64,
    now: DateTime<Utc>,
) -> Result<Opened, Error> {
    let config = queries::get_guild_config(conn, guild_id)?.ok_or("Gym tracker not set up.")?;
    if !queries::user_exists(conn, guild_id, author_id)? {
        return Err("Only people in the gym tracker can dispute a workout.".into());
    }
    let week = queries::get_current_period(conn, guild_id)?
        .ok_or("No active week. An admin needs to run `/gym start`.")?;
    let ends_at = deadline(now, parse_datetime(&week.end_time)?)?;
    let posting = queries::get_disputable_postings(conn, guild_id)?
        .into_iter()
        .find(|p| p.log_id == log_id)
        .ok_or("That workout isn't from this week, or it was already voted on.")?;
    if posting.user_ids.contains(&author_id) {
        return Err("You can't dispute your own workout.".into());
    }
    let voters = queries::get_eligible_voters(conn, guild_id, &posting.user_ids)?;
    let id = queries::insert_dispute(
        conn,
        &posting,
        author_id,
        &format_datetime(&now),
        config.channel_id,
        &format_datetime(&ends_at),
    )?;
    let activity = &posting.key.activity_type;
    let workout = posting.message.map_or_else(
        || format!("**{activity}**"),
        |m| {
            format!(
                "[**{activity}**](https://discord.com/channels/{}/{}/{})",
                posting.key.guild_id, m.channel_id, m.message_id
            )
        },
    );
    let logged = parse_datetime(&posting.key.logged_at)
        .map(|dt| format!(" logged <t:{}:f>", dt.timestamp()))
        .unwrap_or_default();
    let content = format!(
        "{}\n🚩 **Workout Disputed**\n{} says this shouldn't count: {workout} by {}{logged}.\n\nReact ✅ to **remove it** or ❌ to **keep it** — closes when a majority of the {} eligible member(s) agree, or <t:{}:R>.",
        join_comma(&voters),
        mention(author_id),
        join_comma(&posting.user_ids),
        voters.len(),
        ends_at.timestamp()
    );
    let mut post = Post::text(content);
    post.react_with = VOTE_EMOJIS
        .iter()
        .map(|emoji| (*emoji).to_string())
        .collect();
    Ok(Opened {
        id,
        channel_id: config.channel_id,
        post,
        activity_type: posting.key.activity_type.clone(),
        users: posting.user_ids.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::time::parse_datetime;

    #[test]
    fn dispute_deadline_table() {
        const CLOSED: &str = "This week has ended, so its workouts can't be disputed anymore.";
        let at = |s: &str| parse_datetime(s).unwrap();
        let week_end = at("2025-06-08T12:00:00Z");
        for (now, expected) in [
            ("2025-06-08T12:00:00Z", Err(CLOSED)),
            ("2025-06-08T12:00:01Z", Err(CLOSED)),
            ("2025-06-08T11:59:59Z", Ok("2025-06-08T12:00:00Z")),
            ("2025-06-05T12:00:00Z", Ok("2025-06-06T12:00:00Z")),
        ] {
            assert_eq!(deadline(at(now), week_end), expected.map(at), "{now}");
        }
    }
}

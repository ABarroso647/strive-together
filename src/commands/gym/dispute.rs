use super::Context;
use crate::Error;
use crate::db::gym::models::{Posting, VoteTable};
use crate::db::gym::queries::{self, DbResult};
use crate::tasks::gym::votes::{VOTE_HOURS, add_vote_reactions, send_vote_message};
use crate::util::mention::{join_comma, mention};
use crate::util::time::{format_datetime, parse_datetime, short_datetime};
use chrono::{DateTime, Duration, Utc};
use poise::serenity_prelude::{self as serenity, UserId};
use rusqlite::Connection;
use std::collections::HashMap;

/// Start a vote to remove a logged workout that shouldn't count
#[poise::command(slash_command, guild_only)]
pub async fn dispute(
    ctx: Context<'_>,
    #[description = "Workout that shouldn't count (search by name or type)"]
    #[autocomplete = "autocomplete_posting"]
    workout: String,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Must be used in a guild")?.get();
    let author_id = ctx.author().id.get();
    let log_id: i64 = workout
        .parse()
        .map_err(|_| "Pick a workout from the list.")?;
    ctx.defer_ephemeral().await?;
    let now = Utc::now();
    let (dispute_id, posting, channel_id, voters, ends_at) = {
        let conn = ctx.data().db.conn();
        let config =
            queries::get_guild_config(&conn, guild_id)?.ok_or("Gym tracker not set up.")?;
        if !queries::user_exists(&conn, guild_id, author_id)? {
            return Err("Only people in the gym tracker can dispute a workout.".into());
        }
        let week = queries::get_current_period(&conn, guild_id)?
            .ok_or("No active week. An admin needs to run `/gym start`.")?;
        let ends_at = dispute_deadline(now, parse_datetime(&week.end_time)?)?;
        let posting = queries::get_disputable_postings(&conn, guild_id)?
            .into_iter()
            .find(|p| p.log_id == log_id)
            .ok_or("That workout isn't from this week, or it was already voted on.")?;
        if posting.user_ids.contains(&author_id) {
            return Err("You can't dispute your own workout.".into());
        }
        let voters = queries::get_eligible_voters(&conn, guild_id, &posting.user_ids)?;
        let id = queries::insert_dispute(
            &conn,
            &posting,
            author_id,
            &format_datetime(&now),
            config.channel_id,
            &format_datetime(&ends_at),
        )?;
        (id, posting, config.channel_id, voters, ends_at)
    };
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
    let message = match send_vote_message(ctx.serenity_context(), channel_id, content).await {
        Ok(message) => message,
        Err(e) => {
            queries::delete_dispute(&ctx.data().db.conn(), dispute_id)?;
            return Err(e.into());
        }
    };
    queries::set_vote_message(
        &ctx.data().db.conn(),
        VoteTable::Dispute,
        dispute_id,
        message.id.get(),
    )?;
    add_vote_reactions(ctx.serenity_context(), &message).await?;
    let (guild, users) = (posting.key.guild_id, &posting.user_ids);
    tracing::info!(
        "guild={guild} user={author_id} cmd=dispute dispute_id={dispute_id} log_id={log_id} type={activity} users={users:?}"
    );
    ctx.say(format!("Vote posted: {}", message.link())).await?;
    Ok(())
}

fn dispute_deadline(
    now: DateTime<Utc>,
    week_end: DateTime<Utc>,
) -> Result<DateTime<Utc>, &'static str> {
    if now >= week_end {
        return Err("This week has ended, so its workouts can't be disputed anymore.");
    }
    Ok((now + Duration::hours(VOTE_HOURS)).min(week_end))
}

fn disputable_postings(conn: &Connection, guild_id: u64, author_id: u64) -> DbResult<Vec<Posting>> {
    let mut postings = queries::get_disputable_postings(conn, guild_id)?;
    postings.retain(|p| !p.user_ids.contains(&author_id));
    Ok(postings)
}

async fn autocomplete_posting<'a>(
    ctx: Context<'a>,
    partial: &'a str,
) -> Vec<serenity::AutocompleteChoice> {
    let Some(guild_id) = ctx.guild_id() else {
        return vec![];
    };
    let postings =
        disputable_postings(&ctx.data().db.conn(), guild_id.get(), ctx.author().id.get())
            .unwrap_or_default();
    let mut names = HashMap::new();
    for id in postings.iter().flat_map(|p| &p.user_ids) {
        if !names.contains_key(id) {
            let name = guild_id
                .member(ctx.serenity_context(), UserId::new(*id))
                .await
                .map_or_else(|_| format!("User {id}"), |m| m.display_name().to_string());
            names.insert(*id, name);
        }
    }
    let partial = partial.to_lowercase();
    postings
        .iter()
        .map(|p| (posting_label(p, &names), p.log_id))
        .filter(|(label, _)| label.to_lowercase().contains(&partial))
        .take(25)
        .map(|(label, id)| serenity::AutocompleteChoice::new(label, id.to_string()))
        .collect()
}

fn posting_label(posting: &Posting, names: &HashMap<u64, String>) -> String {
    let who = posting
        .user_ids
        .iter()
        .filter_map(|id| names.get(id))
        .map(|name| name.chars().take(14).collect::<String>())
        .collect::<Vec<_>>()
        .join(", ");
    let when = parse_datetime(&posting.key.logged_at)
        .map_or_else(|_| posting.key.logged_at.clone(), |dt| short_datetime(&dt));
    format!("{who} — {} — {when}", posting.key.activity_type)
        .chars()
        .take(100)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing;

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
            assert_eq!(
                dispute_deadline(at(now), week_end),
                expected.map(at),
                "{now}"
            );
        }
    }

    #[test]
    fn autocomplete_table() {
        let (db, period) = testing::configured_guild(&[(1, 3), (2, 3), (3, 3)]);
        let conn = db.conn();
        for (user, activity, at) in [
            (1, "push", "2025-06-02T10:00:00Z"),
            (2, "run", "2025-06-03T10:00:00Z"),
            (1, "pull", "2025-06-04T10:00:00Z"),
            (2, "pull", "2025-06-04T10:00:00Z"),
            (3, "swim", "2025-06-05T10:00:00Z"),
        ] {
            queries::insert_log(&conn, 1, user, period, activity, at).unwrap();
        }
        for (author, expected) in [
            (1, &["swim", "run"][..]),
            (2, &["swim", "push"][..]),
            (3, &["pull", "run", "push"][..]),
        ] {
            let types: Vec<_> = disputable_postings(&conn, 1, author)
                .unwrap()
                .into_iter()
                .map(|p| p.key.activity_type)
                .collect();
            assert_eq!(types, expected, "author {author}");
        }
    }
}

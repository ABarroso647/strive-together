use super::Context;
use crate::Error;
use crate::db::gym::models::Posting;
use crate::db::gym::queries;
use crate::tasks::gym::votes::{VOTE_HOURS, add_vote_reactions, mention_all};
use crate::util::time::{format_datetime, parse_datetime};
use chrono::{DateTime, Duration, Utc};
use poise::serenity_prelude::{self as serenity, ChannelId, UserId};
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
            guild_id,
            &posting,
            author_id,
            &format_datetime(&now),
            config.channel_id,
            &format_datetime(&ends_at),
        )?;
        (id, posting, config.channel_id, voters, ends_at)
    };

    let workout = match (posting.channel_id, posting.message_id) {
        (Some(channel), Some(message)) => format!(
            "[**{}**](https://discord.com/channels/{}/{}/{})",
            posting.activity_type, guild_id, channel, message
        ),
        _ => format!("**{}**", posting.activity_type),
    };
    let logged = match parse_datetime(&posting.logged_at) {
        Ok(dt) => format!(" logged <t:{}:f>", dt.timestamp()),
        Err(_) => String::new(),
    };
    let content = format!(
        "{}\n🚩 **Workout Disputed**\n<@{}> says this shouldn't count: {} by {}{}.\
        \n\nReact ✅ to **remove it** or ❌ to **keep it** — closes when a majority of the \
        {} eligible member(s) agree, or <t:{}:R>.",
        mention_all(&voters),
        author_id,
        workout,
        mention_all(&posting.user_ids),
        logged,
        voters.len(),
        ends_at.timestamp()
    );

    let sent = ChannelId::new(channel_id)
        .send_message(
            ctx.serenity_context(),
            serenity::CreateMessage::new().content(content),
        )
        .await;
    let message = match sent {
        Ok(message) => message,
        Err(e) => {
            queries::delete_dispute(&ctx.data().db.conn(), dispute_id)?;
            return Err(e.into());
        }
    };
    queries::set_dispute_vote_message(&ctx.data().db.conn(), dispute_id, message.id.get())?;
    add_vote_reactions(ctx.serenity_context(), &message).await?;

    tracing::info!(
        "guild={} user={} cmd=dispute dispute_id={} log_id={} type={} users={:?}",
        guild_id,
        author_id,
        dispute_id,
        log_id,
        posting.activity_type,
        posting.user_ids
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

fn disputable_postings(
    conn: &Connection,
    guild_id: u64,
    author_id: u64,
) -> Result<Vec<Posting>, rusqlite::Error> {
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
    let author_id = ctx.author().id.get();
    let postings = {
        let conn = ctx.data().db.conn();
        disputable_postings(&conn, guild_id.get(), author_id).unwrap_or_default()
    };

    let mut names: HashMap<u64, String> = HashMap::new();
    for id in postings.iter().flat_map(|p| &p.user_ids) {
        if !names.contains_key(id) {
            let name = match guild_id
                .member(ctx.serenity_context(), UserId::new(*id))
                .await
            {
                Ok(member) => member.display_name().to_string(),
                Err(_) => format!("User {}", id),
            };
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
    let when = match parse_datetime(&posting.logged_at) {
        Ok(dt) => dt.format("%b %-d %H:%M UTC").to_string(),
        Err(_) => posting.logged_at.clone(),
    };
    format!("{} — {} — {}", who, posting.activity_type, when)
        .chars()
        .take(100)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;

    const GUILD: u64 = 1;

    #[test]
    fn disputes_are_rejected_after_the_week_ends() {
        let week_end = parse_datetime("2025-06-08T12:00:00Z").unwrap();

        assert_eq!(
            dispute_deadline(parse_datetime("2025-06-08T12:00:00Z").unwrap(), week_end),
            Err("This week has ended, so its workouts can't be disputed anymore.")
        );
        assert_eq!(
            dispute_deadline(parse_datetime("2025-06-09T12:00:00Z").unwrap(), week_end),
            Err("This week has ended, so its workouts can't be disputed anymore.")
        );

        // A dispute near the end of the week closes when the week ends, not 24h later.
        assert_eq!(
            dispute_deadline(parse_datetime("2025-06-08T11:59:59Z").unwrap(), week_end).unwrap(),
            week_end
        );
        // Earlier in the week the normal 24h vote window applies.
        assert_eq!(
            dispute_deadline(parse_datetime("2025-06-05T12:00:00Z").unwrap(), week_end).unwrap(),
            parse_datetime("2025-06-06T12:00:00Z").unwrap()
        );
    }

    #[test]
    fn autocomplete_hides_the_callers_own_workouts() {
        let db = Database::new(":memory:").unwrap();
        db.init_schema().unwrap();
        let conn = db.conn();
        for user in [10, 11, 12] {
            queries::insert_user(&conn, GUILD, user, 3).unwrap();
        }
        let period =
            queries::insert_period(&conn, GUILD, "2025-06-01T12:00:00Z", "2025-06-08T12:00:00Z")
                .unwrap();
        queries::insert_log(&conn, GUILD, 10, period, "push", "2025-06-02T10:00:00Z").unwrap();
        queries::insert_log(&conn, GUILD, 11, period, "run", "2025-06-03T10:00:00Z").unwrap();
        queries::insert_log(&conn, GUILD, 10, period, "pull", "2025-06-04T10:00:00Z").unwrap();
        queries::insert_log(&conn, GUILD, 11, period, "pull", "2025-06-04T10:00:00Z").unwrap();
        queries::insert_log(&conn, GUILD, 12, period, "swim", "2025-06-05T10:00:00Z").unwrap();

        let types = |author_id| -> Vec<String> {
            disputable_postings(&conn, GUILD, author_id)
                .unwrap()
                .into_iter()
                .map(|p| p.activity_type)
                .collect()
        };
        assert_eq!(types(10), ["swim", "run"]);
        assert_eq!(types(11), ["swim", "push"]);
        assert_eq!(types(12), ["pull", "run", "push"]);
    }
}

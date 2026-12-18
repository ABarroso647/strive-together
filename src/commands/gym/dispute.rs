use super::Context;
use crate::Error;
use crate::db::gym::models::Posting;
use crate::db::gym::queries;
use crate::tasks::gym::votes::{VOTE_HOURS, add_vote_reactions, mention_all};
use crate::util::time::{format_datetime, parse_datetime};
use chrono::{Duration, Utc};
use poise::serenity_prelude::{self as serenity, ChannelId, UserId};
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
        let ends_at = (now + Duration::hours(VOTE_HOURS)).min(parse_datetime(&week.end_time)?);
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

async fn autocomplete_posting<'a>(
    ctx: Context<'a>,
    partial: &'a str,
) -> Vec<serenity::AutocompleteChoice> {
    let Some(guild_id) = ctx.guild_id() else {
        return vec![];
    };
    let postings = {
        let conn = ctx.data().db.conn();
        queries::get_disputable_postings(&conn, guild_id.get()).unwrap_or_default()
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

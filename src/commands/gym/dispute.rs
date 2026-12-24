use super::Context;
use crate::Error;
use crate::core::vote;
use crate::db::gym::models::{Posting, VoteTable};
use crate::db::gym::queries::{self, DbResult};
use crate::tasks::gym::votes::{add_vote_reactions, send_vote_message};
use crate::util::time::{parse_datetime, short_datetime};
use chrono::Utc;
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
    let opened = {
        let conn = ctx.data().db.conn();
        crate::core::dispute::open(&conn, guild_id, author_id, log_id, now)?
    };
    let message = match send_vote_message(
        ctx.serenity_context(),
        opened.channel_id,
        opened.post.content.clone(),
    )
    .await
    {
        Ok(message) => message,
        Err(e) => {
            queries::delete_dispute(&ctx.data().db.conn(), opened.id)?;
            return Err(e.into());
        }
    };
    {
        let conn = ctx.data().db.conn();
        vote::record_message(&conn, VoteTable::Dispute, opened.id, message.id.get())?;
    }
    add_vote_reactions(ctx.serenity_context(), &message).await?;
    tracing::info!(
        "guild={guild_id} user={author_id} cmd=dispute dispute_id={} log_id={log_id} type={} users={:?}",
        opened.id,
        opened.activity_type,
        opened.users
    );
    ctx.say(format!("Vote posted: {}", message.link())).await?;
    Ok(())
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

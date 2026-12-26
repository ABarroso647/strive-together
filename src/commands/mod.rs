// Command modules - one per tracker type
pub mod gym;

use std::ops::RangeInclusive;

use poise::serenity_prelude as serenity;

use crate::core::respond::{Respond, Visibility};
use crate::core::{self, reactions};
use crate::tasks::gym::votes::{ReactionChange, handle_vote_reaction};
use crate::util::discord::Interaction;
use crate::{Data, Error};

/// Gateway intents the bot connects with.
pub const INTENTS: serenity::GatewayIntents =
    serenity::GatewayIntents::non_privileged().union(serenity::GatewayIntents::GUILD_MEMBERS);

/// Register all commands
pub fn commands() -> Vec<poise::Command<Data, Error>> {
    vec![
        gym::gym(),
        // Future: calories::calories(),
    ]
}

/// Registers `commands` to every guild in `guilds` after clearing global commands. Failures are
/// logged; startup goes on.
pub async fn register(
    ctx: &serenity::Context,
    commands: &[poise::Command<Data, Error>],
    guilds: impl IntoIterator<Item = serenity::GuildId>,
) {
    if let Err(e) =
        poise::builtins::register_globally(ctx, &[] as &[poise::Command<Data, Error>]).await
    {
        tracing::warn!("Failed to clear global commands: {e}");
    }
    let mut registered = 0;
    for guild_id in guilds {
        match poise::builtins::register_in_guild(ctx, commands, guild_id).await {
            Ok(()) => registered += 1,
            Err(e) => tracing::warn!("Failed to register commands to guild {guild_id}: {e}"),
        }
    }
    tracing::info!("Commands registered to {registered} guild(s)");
}

const NAME_CHARS: RangeInclusive<usize> = 1..=32;
const DESCRIPTION_CHARS: RangeInclusive<usize> = 1..=100;
const MAX_OPTIONS: usize = 25;
const MAX_CHOICES: usize = 25;

fn checked_items(item: &serde_json::Value, key: &str) -> Vec<serde_json::Value> {
    item[key].as_array().cloned().unwrap_or_default()
}

fn checked_chars(item: &serde_json::Value, key: &str) -> usize {
    item[key].as_str().map_or(0, |s| s.chars().count())
}

/// Checks `item` and its options against Discord's limits; returns how many items it checked.
fn check_item(path: &str, item: &serde_json::Value, problems: &mut Vec<String>) -> usize {
    let name = item["name"].as_str().unwrap_or_default();
    let path = format!("{path} {name}");
    let valid_char = |c: char| c == '-' || c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit();
    if !NAME_CHARS.contains(&name.chars().count()) || !name.chars().all(valid_char) {
        problems.push(format!("{path}: invalid name"));
    }
    let description = checked_chars(item, "description");
    if !DESCRIPTION_CHARS.contains(&description) {
        problems.push(format!("{path}: description has {description} characters"));
    }
    let choices = checked_items(item, "choices");
    if choices.len() > MAX_CHOICES {
        problems.push(format!("{path}: {} choices", choices.len()));
    }
    for choice in &choices {
        if !DESCRIPTION_CHARS.contains(&checked_chars(choice, "name")) {
            problems.push(format!("{path}: choice name {}", choice["name"]));
        }
        if let Some(value) = choice["value"].as_str()
            && !DESCRIPTION_CHARS.contains(&value.chars().count())
        {
            problems.push(format!("{path}: choice value {value}"));
        }
    }
    let options = checked_items(item, "options");
    if options.len() > MAX_OPTIONS {
        problems.push(format!("{path}: {} options", options.len()));
    }
    1 + options
        .iter()
        .map(|option| check_item(&path, option, problems))
        .sum::<usize>()
}

/// Checks a serialized application command registration payload against Discord's limits: names
/// and descriptions, at most 25 options per item and 25 choices per option. Returns how many
/// items were checked and every problem found.
pub fn registration_problems(payload: &[serde_json::Value]) -> (usize, Vec<String>) {
    let mut problems = Vec::new();
    let checked = payload
        .iter()
        .map(|command| check_item("/", command, &mut problems))
        .sum();
    (checked, problems)
}

/// The bot's commands, event handler and error handler; startup work lives in the binary's setup.
pub fn options() -> poise::FrameworkOptions<Data, Error> {
    poise::FrameworkOptions {
        commands: commands(),
        event_handler: |ctx, event, _framework, data| {
            Box::pin(async move {
                match event {
                    serenity::FullEvent::ReactionAdd { add_reaction } => {
                        handle_reaction(ctx, data, add_reaction, true).await?;
                    }
                    serenity::FullEvent::ReactionRemove { removed_reaction } => {
                        handle_reaction(ctx, data, removed_reaction, false).await?;
                    }
                    _ => {}
                }
                Ok(())
            })
        },
        on_error: |error| Box::pin(on_error(error)),
        ..Default::default()
    }
}

async fn handle_reaction(
    ctx: &serenity::Context,
    data: &Data,
    reaction: &serenity::Reaction,
    added: bool,
) -> Result<(), Error> {
    if let (serenity::ReactionType::Unicode(emoji), Some(user_id)) =
        (&reaction.emoji, reaction.user_id)
    {
        let conn = data.db.conn();
        if added && user_id != ctx.cache.current_user().id {
            reactions::add(
                &conn,
                reaction.message_id.get(),
                user_id.get(),
                emoji,
                data.clock.now(),
            )?;
        } else if !added {
            reactions::remove(&conn, reaction.message_id.get(), user_id.get(), emoji)?;
        }
    }
    handle_vote_reaction(
        ctx,
        data,
        reaction,
        if added {
            ReactionChange::Added
        } else {
            ReactionChange::Removed
        },
    )
    .await
}

async fn on_error(error: poise::FrameworkError<'_, Data, Error>) {
    match error {
        poise::FrameworkError::Command { error, ctx, .. } => {
            let failure = core::failure(&error);
            let name = &ctx.command().qualified_name;
            if failure.level == tracing::Level::ERROR {
                tracing::error!("Internal error in /{name}: {error:?}");
            } else {
                tracing::debug!("Command user error in /{name}: {error}");
            }
            let io = Interaction::new(ctx);
            let _ = io.reply(failure.reply, failure.visibility).await;
        }
        poise::FrameworkError::ArgumentParse { error, ctx, .. } => {
            let _ = ctx
                .send(
                    poise::CreateReply::default()
                        .content(format!("Invalid argument: {}", error))
                        .ephemeral(true),
                )
                .await;
        }
        poise::FrameworkError::MissingUserPermissions { ctx, .. } => {
            let failure = core::failure(&core::MissingPermissions.into());
            let name = &ctx.command().qualified_name;
            tracing::debug!("Command user error in /{name}: lacking permissions");
            let _ = Interaction::new(ctx)
                .reply(failure.reply, failure.visibility)
                .await;
        }
        error @ (poise::FrameworkError::CommandCheckFailed { .. }
        | poise::FrameworkError::CommandStructureMismatch { .. }) => {
            tracing::error!("Framework error: {error:?}");
            if let Some(ctx) = error.ctx() {
                let reply = core::INTERNAL_ERROR_MESSAGE.to_string();
                let _ = Interaction::new(ctx)
                    .reply(reply, Visibility::Ephemeral)
                    .await;
            }
        }
        other => {
            if let Err(e) = poise::builtins::on_error(other).await {
                tracing::error!("Failed to answer a framework error: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn registered_commands_fit_discord_limits() {
        let commands = poise::builtins::create_application_commands(&super::commands());
        let payload = serde_json::to_value(&commands).unwrap();
        let payload = payload.as_array().unwrap();
        let (checked, problems) = super::registration_problems(payload);
        assert!(checked > payload.len(), "options were not walked");
        assert!(problems.is_empty(), "{problems:#?}");
    }
}

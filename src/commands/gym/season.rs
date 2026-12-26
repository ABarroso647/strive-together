use super::Context;
use crate::Error;
use crate::core::command::Command;
use crate::util::discord::Interaction;

/// Season management
#[poise::command(slash_command, guild_only, subcommands("new", "end", "list"))]
pub async fn season(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Close the current season and start the next one; current week carries over.
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR")]
pub async fn new(ctx: Context<'_>) -> Result<(), Error> {
    Interaction::new(ctx).run(Command::SeasonNew).await?;
    Ok(())
}

/// End the current season without starting a new one (off-season)
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR")]
pub async fn end(ctx: Context<'_>) -> Result<(), Error> {
    Interaction::new(ctx).run(Command::SeasonEnd).await?;
    Ok(())
}

/// List all seasons for this server
#[poise::command(slash_command, guild_only)]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    Interaction::new(ctx).run(Command::SeasonList).await?;
    Ok(())
}

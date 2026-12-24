use super::Context;
use crate::Error;
use crate::core::command::Command;
use crate::util::discord::Interaction;

/// Season management
#[poise::command(slash_command, guild_only, subcommands("new", "end", "list"))]
pub async fn season(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Close the current season, post its wrapped, and start the next one
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR")]
pub async fn new(
    ctx: Context<'_>,
    #[description = "True: close the current week now and count it in the ending season. False: it counts toward the new season."]
    include_current_week: bool,
) -> Result<(), Error> {
    Interaction::new(ctx)
        .run(Command::SeasonNew {
            include_current_week,
        })
        .await?;
    Ok(())
}

/// End the current season and post its wrapped, without starting a new one (off-season)
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR")]
pub async fn end(
    ctx: Context<'_>,
    #[description = "True: close the current week now and count it in the ending season. False: it becomes off-season."]
    include_current_week: bool,
) -> Result<(), Error> {
    Interaction::new(ctx)
        .run(Command::SeasonEnd {
            include_current_week,
        })
        .await?;
    Ok(())
}

/// List all seasons for this server
#[poise::command(slash_command, guild_only)]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    Interaction::new(ctx).run(Command::SeasonList).await?;
    Ok(())
}

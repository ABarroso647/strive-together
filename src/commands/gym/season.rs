use super::Context;
use crate::Error;
use crate::core::season::{self as core_season, FinalWeek};
use crate::tasks::gym::weekly_check::post_rollover;
use chrono::Utc;

/// Season management
#[poise::command(slash_command, guild_only, subcommands("new", "end", "list"))]
pub async fn season(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

/// Close the current season and start the next one; current week carries over.
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR")]
pub async fn new(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Must be used in a guild")?.get();

    let response = {
        let conn = ctx.data().db.conn();
        core_season::new(&conn, guild_id, ctx.author().id.get(), Utc::now())?
    };

    ctx.say(response).await?;
    Ok(())
}

/// End the current season without starting a new one (off-season)
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR")]
pub async fn end(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Must be used in a guild")?.get();

    let ending = {
        let conn = ctx.data().db.conn();
        core_season::prepare_end(&conn, guild_id)?
    };

    if matches!(ending.week, FinalWeek::Active(_)) {
        ctx.defer().await?;
        post_rollover(
            &ctx.serenity_context().http,
            ctx.data(),
            &ending.config,
            |people, now| core_season::final_week(&ctx.data().db, &ending, people, now),
        )
        .await?;
    }

    let response = {
        let conn = ctx.data().db.conn();
        core_season::close(&conn, ctx.author().id.get(), &ending, Utc::now())?
    };
    ctx.say(response).await?;
    Ok(())
}

/// List all seasons for this server
#[poise::command(slash_command, guild_only)]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Must be used in a guild")?.get();

    let response = {
        let conn = ctx.data().db.conn();
        core_season::list(&conn, guild_id)?
    };

    ctx.say(response).await?;
    Ok(())
}

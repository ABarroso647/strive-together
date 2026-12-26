use super::Context;
use crate::Error;
use crate::core::season::{self as core_season, After, CurrentWeek};
use crate::core::wrapped::stats::participants;
use crate::core::wrapped::wrapped_posts;
use crate::tasks::gym::weekly_check::post_rollover;
use crate::util::discord::{download, fetch_people_with_avatars, send_post};
use chrono::Utc;
use poise::serenity_prelude::{ChannelId, Http};
use std::time::Duration;

const REFRESH_URLS: &str = "https://discord.com/api/v10/attachments/refresh-urls";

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
    close_season(ctx, After::NextSeason, include_current_week).await
}

/// End the current season and post its wrapped, without starting a new one (off-season)
#[poise::command(slash_command, guild_only, required_permissions = "ADMINISTRATOR")]
pub async fn end(
    ctx: Context<'_>,
    #[description = "True: close the current week now and count it in the ending season. False: it becomes off-season."]
    include_current_week: bool,
) -> Result<(), Error> {
    close_season(ctx, After::OffSeason, include_current_week).await
}

async fn close_season(
    ctx: Context<'_>,
    after: After,
    include_current_week: bool,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Must be used in a guild")?.get();
    let data = ctx.data();
    let http = &ctx.serenity_context().http;
    let current_week = CurrentWeek::from(include_current_week);
    let closing = core_season::prepare(&data.db.conn(), guild_id, after, current_week)?;
    let command_channel = ctx.channel_id().get();
    let gym_channel = ChannelId::new(closing.config.channel_id);

    ctx.defer().await?;
    let now = Utc::now();
    if closing.needs_rollover(now) {
        post_rollover(http, data, &closing.config, |people, _| {
            core_season::final_week(&data.db, &closing, people, now)
        })
        .await?;
    }

    let (closed, members) = {
        let conn = data.db.conn();
        let closed =
            core_season::close(&conn, ctx.author().id.get(), &closing, command_channel, now)?;
        let members = match closed.season_id {
            Some(season_id) => participants(&conn, guild_id, season_id)?,
            None => Vec::new(),
        };
        (closed, members)
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()?;
    let people = fetch_people_with_avatars(http, &client, guild_id, &members).await;

    let recap = core_season::recap(&data.db.conn(), closed, &people)?;
    let photo_url = recap.hyped().and_then(|h| h.photo_url.clone());
    let (reply, wrapped) = recap.into_parts();
    ctx.say(reply).await?;

    let photo = match photo_url {
        Some(url) => refreshed_download(http, &client, &url)
            .await
            .map_err(|e| tracing::warn!("guild={guild_id} hyped photo unavailable: {e}"))
            .ok(),
        None => None,
    };
    if let Some(wrapped) = wrapped {
        let render = move || wrapped_posts(&wrapped, &people, photo.as_deref());
        for post in tokio::task::spawn_blocking(render).await?? {
            send_post(http, gym_channel, post).await?;
        }
    }
    Ok(())
}

/// Stored attachment URLs expire, so ask Discord for a fresh one before downloading.
async fn refreshed_download(
    http: &Http,
    client: &reqwest::Client,
    url: &str,
) -> Result<Vec<u8>, Error> {
    let body = serde_json::json!({ "attachment_urls": [url] }).to_string();
    let response = client
        .post(REFRESH_URLS)
        .header("Authorization", http.token())
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await?
        .error_for_status()?;
    let refreshed: serde_json::Value = serde_json::from_slice(&response.bytes().await?)?;
    let fresh = refreshed["refreshed_urls"][0]["refreshed"]
        .as_str()
        .ok_or("no refreshed URL in the response")?;
    download(client, fresh).await
}

/// List all seasons for this server
#[poise::command(slash_command, guild_only)]
pub async fn list(ctx: Context<'_>) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Must be used in a guild")?.get();

    let response = core_season::list(&ctx.data().db.conn(), guild_id)?;

    ctx.say(response).await?;
    Ok(())
}

use crate::core::command::{self, Command, Ran};
use crate::core::loa;
use crate::core::respond::{Respond, Visibility};
use crate::db::gym::queries;
use crate::tasks::gym::votes::close_vote;
use crate::util::discord::{HttpIo, Interaction};
use crate::{Data, Error};
use poise::serenity_prelude::{self as serenity};

type Context<'a> = poise::Context<'a, Data, Error>;

/// Leave of absence commands
#[poise::command(slash_command, guild_only, subcommands("loa_request", "loa_resolve"))]
pub async fn loa(_ctx: Context<'_>) -> Result<(), Error> {
    Ok(())
}

#[derive(Debug, poise::Modal)]
#[name = "Leave of Absence Request"]
struct LoaModal {
    #[name = "Number of weeks (1–12)"]
    #[placeholder = "e.g. 2"]
    #[min_length = 1]
    #[max_length = 2]
    weeks: String,

    #[name = "Start date (optional)"]
    #[placeholder = "YYYY-MM-DD — leave blank for the current period"]
    start_date: Option<String>,
}

/// Request a leave of absence — server votes to approve or deny within 24 hours
#[poise::command(slash_command, guild_only, rename = "request")]
pub async fn loa_request(ctx: poise::ApplicationContext<'_, Data, Error>) -> Result<(), Error> {
    let io = Interaction::new(poise::Context::Application(ctx));
    let Some(modal_data) = poise::execute_modal(ctx, None::<LoaModal>, None).await? else {
        let cancelled = "LOA request cancelled.".to_string();
        return io.reply(cancelled, Visibility::Ephemeral).await;
    };
    let command = Command::LoaRequest {
        weeks: modal_data.weeks,
        start_date: modal_data.start_date,
    };
    let Ran::Asked(asked) = io.run(command).await? else {
        return Ok(());
    };
    let mut confirm_msg = io.message().await.ok_or("LOA prompt was not sent")?;

    let requester_discord_id = ctx.interaction.user.id;
    let confirm_msg_id = confirm_msg.id;
    let clicked = serenity::ComponentInteractionCollector::new(ctx.serenity_context)
        .filter(move |i| i.message.id == confirm_msg_id && i.user.id == requester_discord_id)
        .timeout(std::time::Duration::from_secs(loa::PROMPT_TIMEOUT_SECS))
        .await;

    let mci = match clicked {
        None => {
            // Timed out — remove buttons so it can't be clicked late
            confirm_msg
                .edit(
                    ctx.serenity_context,
                    serenity::EditMessage::new()
                        .content(loa::TIMED_OUT)
                        .components(vec![]),
                )
                .await
                .ok();
            return Ok(());
        }
        Some(mci) => mci,
    };

    // Dismiss the confirmation message entirely
    mci.create_response(
        ctx.serenity_context,
        serenity::CreateInteractionResponse::Acknowledge,
    )
    .await?;
    ctx.interaction
        .delete_followup(ctx.serenity_context, confirm_msg.id)
        .await
        .ok();

    command::answer(
        &HttpIo(&ctx.serenity_context.http),
        &ctx.data.db,
        &asked,
        &mci.data.custom_id,
    )
    .await
}

/// Force-resolve a pending LOA vote immediately based on current reactions (admin only)
#[poise::command(
    slash_command,
    guild_only,
    rename = "resolve",
    required_permissions = "ADMINISTRATOR"
)]
pub async fn loa_resolve(
    ctx: Context<'_>,
    #[description = "User whose pending LOA vote to resolve now"] user: serenity::User,
) -> Result<(), Error> {
    let guild_id = ctx.guild_id().ok_or("Must be used in a guild")?.get();

    let loa = {
        let conn = ctx.data().db.conn();
        queries::get_pending_loa_for_user(&conn, guild_id, user.id.get())?
    };

    let loa = match loa {
        Some(l) => l,
        None => {
            ctx.say(format!("<@{}> has no pending LOA request.", user.id.get()))
                .await?;
            return Ok(());
        }
    };

    close_vote(&ctx.serenity_context().http, &ctx.data().db, &loa).await?;

    ctx.say("LOA vote resolved.").await?;
    Ok(())
}

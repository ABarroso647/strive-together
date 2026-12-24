use crate::core::loa::{self as core_loa, Confirmation};
use crate::db::gym::queries;
use crate::tasks::gym::votes::{add_vote_reactions, close_vote, send_vote_message};
use crate::util::time::format_datetime;
use crate::{Data, Error};
use chrono::Utc;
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

async fn followup_ephemeral(
    ctx: poise::ApplicationContext<'_, Data, Error>,
    content: &str,
) -> Result<(), Error> {
    ctx.interaction
        .create_followup(
            ctx.serenity_context,
            serenity::CreateInteractionResponseFollowup::new()
                .content(content)
                .ephemeral(true),
        )
        .await?;
    Ok(())
}

/// Request a leave of absence — server votes to approve or deny within 24 hours
#[poise::command(slash_command, guild_only, rename = "request")]
pub async fn loa_request(ctx: poise::ApplicationContext<'_, Data, Error>) -> Result<(), Error> {
    let modal_data = match poise::execute_modal(ctx, None::<LoaModal>, None).await? {
        Some(data) => data,
        None => {
            followup_ephemeral(ctx, "LOA request cancelled.").await?;
            return Ok(());
        }
    };

    let weeks = match core_loa::parse_weeks(&modal_data.weeks) {
        Ok(weeks) => weeks,
        Err(e) => {
            followup_ephemeral(ctx, &e.to_string()).await?;
            return Ok(());
        }
    };
    let guild_id = ctx
        .interaction
        .guild_id
        .ok_or("Must be used in a guild")?
        .get();
    let user_id = ctx.interaction.user.id.get();
    let result = {
        let conn = ctx.data.db.conn();
        core_loa::request(
            &conn,
            guild_id,
            user_id,
            weeks,
            modal_data.start_date.as_deref(),
        )
    };
    let request = match result {
        Ok(request) => request,
        Err(e) if crate::core::is_internal(&e) => return Err(e),
        Err(e) => {
            followup_ephemeral(ctx, &e.to_string()).await?;
            return Ok(());
        }
    };

    // --- Snap LOA window to period boundaries ---
    // Periods are exactly 7 days. LOA always starts at a period boundary and
    // covers exactly N complete periods (so rollover exemption is clean).

    // --- Confirmation step ---
    let (confirm_content, buttons) = match request.confirmation(weeks) {
        Confirmation::Post { content } => (
            content,
            vec![
                serenity::CreateButton::new("loa_confirm")
                    .label("Post Vote")
                    .style(serenity::ButtonStyle::Success),
                serenity::CreateButton::new("loa_cancel")
                    .label("Cancel")
                    .style(serenity::ButtonStyle::Secondary),
            ],
        ),
        Confirmation::Rollover { content } => (
            content,
            vec![
                serenity::CreateButton::new("loa_confirm_extra")
                    .label(core_loa::weeks_label(weeks + 1))
                    .style(serenity::ButtonStyle::Success),
                serenity::CreateButton::new("loa_confirm")
                    .label(format!("Just {}", core_loa::weeks_label(weeks)))
                    .style(serenity::ButtonStyle::Primary),
                serenity::CreateButton::new("loa_cancel")
                    .label("Cancel")
                    .style(serenity::ButtonStyle::Secondary),
            ],
        ),
    };

    let mut confirm_msg = ctx
        .interaction
        .create_followup(
            ctx.serenity_context,
            serenity::CreateInteractionResponseFollowup::new()
                .content(confirm_content)
                .ephemeral(true)
                .components(vec![serenity::CreateActionRow::Buttons(buttons)]),
        )
        .await?;

    let requester_discord_id = ctx.interaction.user.id;
    let confirm_msg_id = confirm_msg.id;
    let clicked = serenity::ComponentInteractionCollector::new(ctx.serenity_context)
        .filter(move |i| i.message.id == confirm_msg_id && i.user.id == requester_discord_id)
        .timeout(std::time::Duration::from_secs(60))
        .await;

    let mci = match clicked {
        None => {
            // Timed out — remove buttons so it can't be clicked late
            confirm_msg
                .edit(
                    ctx.serenity_context,
                    serenity::EditMessage::new()
                        .content("LOA request timed out.")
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

    if mci.data.custom_id == "loa_cancel" {
        return Ok(());
    }

    let weeks = if mci.data.custom_id == "loa_confirm_extra" {
        weeks + 1
    } else {
        weeks
    };
    let draft = request.vote(weeks, Utc::now())?;

    // --- Post vote message ---
    let vote_msg = send_vote_message(
        ctx.serenity_context(),
        request.channel_id,
        draft.post.content.clone(),
    )
    .await?;

    // --- Persist ---
    let loa_id = {
        let conn = ctx.data.db.conn();
        core_loa::open(&conn, &request, &draft, vote_msg.id.get())?
    };
    add_vote_reactions(ctx.serenity_context(), &vote_msg).await?;

    let loa_start_str = format_datetime(&draft.loa_start);
    let loa_end_str = format_datetime(&draft.loa_end);
    tracing::info!(
        "guild={} user={} cmd=loa_request weeks={} start={} end={} loa_id={}",
        guild_id,
        user_id,
        weeks,
        &loa_start_str[..10],
        &loa_end_str[..10],
        loa_id
    );

    Ok(())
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

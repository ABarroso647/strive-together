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
    let timeout = std::time::Duration::from_secs(loa::MODAL_TIMEOUT_SECS);
    let Some(modal_data) = poise::execute_modal(ctx, None::<LoaModal>, Some(timeout)).await? else {
        let cancelled = loa::MODAL_CANCELLED.to_string();
        return io.reply(cancelled, Visibility::Ephemeral).await;
    };
    let command = Command::LoaRequest {
        weeks: modal_data.weeks,
        start_date: modal_data.start_date,
    };
    let Ran::Asked(asked) = io.run(command).await? else {
        return Ok(());
    };
    let Some(button) = io.await_click(&asked.prompt).await? else {
        return Ok(());
    };
    let http = HttpIo::new(&ctx.serenity_context.http, ctx.data.clock);
    command::answer(&http, &ctx.data.db, &asked, &button).await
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

    close_vote(&ctx.serenity_context().http, ctx.data(), &loa).await?;

    ctx.say("LOA vote resolved.").await?;
    Ok(())
}

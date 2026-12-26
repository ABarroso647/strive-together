use super::Context;
use crate::Error;
use crate::core::command::{Command, Image};
use crate::core::log::WeeksAgo;
use crate::db::gym::queries;
use crate::util::discord::Interaction;
use poise::serenity_prelude as serenity;

fn tagged_users(user2: &Option<serenity::User>, user3: &Option<serenity::User>) -> Vec<u64> {
    [user2, user3]
        .into_iter()
        .flatten()
        .map(|u| u.id.get())
        .collect()
}

/// Log a workout
#[poise::command(slash_command, guild_only)]
pub async fn log(
    ctx: Context<'_>,
    #[description = "Activity group"]
    #[autocomplete = "autocomplete_group"]
    group: String,
    #[description = "Activity type"]
    #[autocomplete = "autocomplete_activity_type"]
    activity_type: String,
    #[description = "Additional user 1"] user2: Option<serenity::User>,
    #[description = "Additional user 2"] user3: Option<serenity::User>,
    #[description = "Optional image"] image: Option<serenity::Attachment>,
) -> Result<(), Error> {
    let _ = group; // used only for autocomplete filtering
    let command = Command::Log {
        activity_type,
        others: tagged_users(&user2, &user3),
        image: image.map(|att| Image {
            url: att.url,
            filename: att.filename,
        }),
    };
    Interaction::new(ctx).run(command).await?;
    Ok(())
}

/// Log a workout retroactively for a past week
#[poise::command(slash_command, guild_only)]
pub async fn log_past(
    ctx: Context<'_>,
    #[description = "Activity group"]
    #[autocomplete = "autocomplete_group"]
    group: String,
    #[description = "Activity type"]
    #[autocomplete = "autocomplete_activity_type"]
    activity_type: String,
    #[description = "How many weeks ago (1 = last week, 2 = two weeks ago, up to 12)"]
    #[min = 1_i32]
    #[max = 12_i32]
    weeks_ago: i32,
    #[description = "Additional user 1"] user2: Option<serenity::User>,
    #[description = "Additional user 2"] user3: Option<serenity::User>,
) -> Result<(), Error> {
    let _ = group; // used only for autocomplete filtering
    let command = Command::LogPast {
        activity_type,
        weeks_ago: WeeksAgo::new(weeks_ago)?,
        others: tagged_users(&user2, &user3),
    };
    Interaction::new(ctx).run(command).await?;
    Ok(())
}

/// Autocomplete for group names
async fn autocomplete_group<'a>(ctx: Context<'a>, partial: &'a str) -> Vec<String> {
    let guild_id = match ctx.guild_id() {
        Some(id) => id.get(),
        None => return vec![],
    };
    let db = &ctx.data().db;
    let conn = db.conn();
    queries::get_activity_groups(&conn, guild_id)
        .unwrap_or_default()
        .into_iter()
        .filter(|g| g.to_lowercase().contains(&partial.to_lowercase()))
        .take(25)
        .collect()
}

/// Walk into SubCommand/SubCommandGroup nesting to find the actual param options
fn resolve_options(opts: &[serenity::CommandDataOption]) -> &[serenity::CommandDataOption] {
    for opt in opts {
        match &opt.value {
            serenity::CommandDataOptionValue::SubCommand(inner)
            | serenity::CommandDataOptionValue::SubCommandGroup(inner) => {
                return resolve_options(inner);
            }
            _ => {}
        }
    }
    opts
}

/// Autocomplete function for activity types — filters by group if one is selected
async fn autocomplete_activity_type<'a>(ctx: Context<'a>, partial: &'a str) -> Vec<String> {
    let guild_id = match ctx.guild_id() {
        Some(id) => id.get(),
        None => return vec![],
    };

    // group param is nested under the subcommand wrapper — resolve it
    let group_filter = if let poise::Context::Application(app_ctx) = ctx {
        let opts = resolve_options(&app_ctx.interaction.data.options);
        opts.iter().find(|o| o.name == "group").and_then(|o| {
            if let serenity::CommandDataOptionValue::String(s) = &o.value {
                Some(s.clone())
            } else {
                None
            }
        })
    } else {
        None
    };

    let db = &ctx.data().db;
    let conn = db.conn();

    let types = match group_filter {
        Some(ref group) => queries::get_group_types(&conn, guild_id, group).unwrap_or_default(),
        None => queries::get_activity_types(&conn, guild_id).unwrap_or_default(),
    };

    types
        .into_iter()
        .filter(|t| t.to_lowercase().contains(&partial.to_lowercase()))
        .take(25)
        .collect()
}

use gym_tracker_bot::core::{self, reactions};
use gym_tracker_bot::{Data, Error, commands, db, tasks};
use poise::serenity_prelude as serenity;
use std::sync::Arc;
use tasks::gym::votes::{ReactionChange, handle_vote_reaction};

async fn handle_reaction(
    ctx: &serenity::Context,
    data: &Data,
    reaction: &serenity::Reaction,
    added: bool,
) -> Result<(), Error> {
    if let (serenity::ReactionType::Unicode(emoji), Some(user_id)) =
        (&reaction.emoji, reaction.user_id)
    {
        let is_bot = user_id == ctx.cache.current_user().id;
        if !(added && is_bot) {
            let conn = data.db.conn();
            if added {
                reactions::add(
                    &conn,
                    reaction.message_id.get(),
                    user_id.get(),
                    emoji,
                    chrono::Utc::now(),
                )?;
            } else {
                reactions::remove(&conn, reaction.message_id.get(), user_id.get(), emoji)?;
            }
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

#[tokio::main]
async fn main() {
    // Initialize logging
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("gym_tracker_bot=debug".parse().unwrap())
                .add_directive("poise=info".parse().unwrap())
                .add_directive("serenity=info".parse().unwrap()),
        )
        .init();

    // Load environment variables
    if let Err(e) = dotenvy::dotenv() {
        tracing::warn!("No .env file found: {}", e);
    }

    // Get Discord token
    let token = std::env::var("DISCORD_TOKEN").expect("DISCORD_TOKEN must be set");

    // Get database path (default to ./data/gym_tracker.db)
    let db_path =
        std::env::var("DATABASE_PATH").unwrap_or_else(|_| "data/gym_tracker.db".to_string());

    // Ensure data directory exists
    if let Some(parent) = std::path::Path::new(&db_path).parent() {
        std::fs::create_dir_all(parent).expect("Failed to create data directory");
    }

    // Initialize database
    let database = db::Database::new(&db_path).expect("Failed to open database");
    database
        .init_schema()
        .expect("Failed to initialize database schema");
    tracing::info!("Database initialized at {}", db_path);

    // Create shared data for background tasks
    let shared_data = Arc::new(Data { db: database });
    let framework_data = shared_data.clone();

    // Create framework
    let framework = poise::Framework::builder()
        .options(poise::FrameworkOptions {
            commands: commands::commands(),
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
            on_error: |error| {
                Box::pin(async move {
                    match error {
                        poise::FrameworkError::Command { error, ctx, .. } => {
                            if core::is_internal(&error) {
                                tracing::error!(
                                    "Internal error in /{}: {:?}",
                                    ctx.command().qualified_name,
                                    error
                                );
                            } else {
                                tracing::debug!(
                                    "Command user error in /{}: {}",
                                    ctx.command().qualified_name,
                                    error
                                );
                            }
                            let msg = core::error_message(&error);
                            let _ = ctx
                                .send(poise::CreateReply::default().content(msg).ephemeral(true))
                                .await;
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
                        other => {
                            tracing::error!("Framework error: {:?}", other);
                        }
                    }
                })
            },
            ..Default::default()
        })
        .setup(move |ctx, _ready, framework| {
            let data = framework_data;
            let http = ctx.http.clone();
            Box::pin(async move {
                tracing::info!("Bot is ready! Registering commands...");

                // Clear any previously registered global commands
                if let Err(e) =
                    poise::builtins::register_globally(ctx, &[] as &[poise::Command<Data, Error>])
                        .await
                {
                    tracing::warn!("Failed to clear global commands: {}", e);
                }

                // Register commands to every guild for instant propagation.
                // Fine for small deployments — at 100+ guilds, switch to
                // register_globally() to avoid startup API call volume.
                let guilds = ctx.cache.guilds();
                for guild_id in &guilds {
                    if let Err(e) = poise::builtins::register_in_guild(
                        ctx,
                        &framework.options().commands,
                        *guild_id,
                    )
                    .await
                    {
                        tracing::warn!("Failed to register commands to guild {}: {}", guild_id, e);
                    }
                }
                tracing::info!("Commands registered to {} guild(s)", guilds.len());

                // Set bot presence
                ctx.set_activity(Some(serenity::ActivityData::playing("No painZ No gainZ")));

                // Start background tasks for each tracker
                tasks::start_gym_weekly_check(http, data.clone());
                tracing::info!("Background tasks started!");

                // Create new Data instance for framework
                let db_path = std::env::var("DATABASE_PATH")
                    .unwrap_or_else(|_| "data/gym_tracker.db".to_string());
                let database = db::Database::new(&db_path).expect("Failed to open database");

                Ok(Data { db: database })
            })
        })
        .build();

    // Create client
    let intents =
        serenity::GatewayIntents::non_privileged() | serenity::GatewayIntents::GUILD_MEMBERS;

    let mut client = serenity::ClientBuilder::new(token, intents)
        .framework(framework)
        .await
        .expect("Failed to create client");

    // Start the bot
    tracing::info!("Starting bot...");

    if let Err(e) = client.start().await {
        tracing::error!("Client error: {}", e);
    }
}

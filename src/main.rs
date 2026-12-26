use gym_tracker_bot::{Data, commands, db, tasks};
use poise::serenity_prelude as serenity;
use std::sync::Arc;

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
    let shared_data = Arc::new(Data::new(database));
    let framework_data = shared_data.clone();

    // Create framework
    let framework = poise::Framework::builder()
        .options(commands::options())
        .setup(move |ctx, _ready, framework| {
            let data = framework_data;
            let http = ctx.http.clone();
            Box::pin(async move {
                tracing::info!("Bot is ready! Registering commands...");
                commands::register(ctx, &framework.options().commands, ctx.cache.guilds()).await;

                // Set bot presence
                ctx.set_activity(Some(serenity::ActivityData::playing("No painZ No gainZ")));

                // Start background tasks for each tracker
                tasks::start_gym_weekly_check(http, data.clone());
                tracing::info!("Background tasks started!");

                // Create new Data instance for framework
                let db_path = std::env::var("DATABASE_PATH")
                    .unwrap_or_else(|_| "data/gym_tracker.db".to_string());
                let database = db::Database::new(&db_path).expect("Failed to open database");

                Ok(Data::new(database))
            })
        })
        .build();

    // Create client
    let mut client = serenity::ClientBuilder::new(token, commands::INTENTS)
        .framework(framework)
        .await
        .expect("Failed to create client");

    // Start the bot
    tracing::info!("Starting bot...");

    if let Err(e) = client.start().await {
        tracing::error!("Client error: {}", e);
    }
}

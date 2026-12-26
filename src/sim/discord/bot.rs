use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use poise::serenity_prelude::{ClientBuilder, GatewayIntents};
use serde_json::{Value, json};

use super::{FakeDiscord, Guild, Member, permissions};
use crate::db::Database;
use crate::sim::seed::Seeded;
use crate::tasks::gym::{votes, weekly_check};
use crate::util::clock::Clock;
use crate::{Data, commands};

/// How long the fake must see no socket activity before the bot counts as waiting. Loopback
/// delivery takes microseconds; this only covers the kernel handing over connections and bytes.
const QUIET: Duration = Duration::from_millis(25);

/// Lets the bot run until it waits on input or on a timer: no connection, request or gateway frame
/// reaches the fake for `QUIET` of real time while the bot keeps getting the CPU. Never moves the
/// bot's clock.
pub async fn settle(discord: &FakeDiscord) {
    let mut seen = discord.progress();
    let (mut quiet_since, mut quiet_rounds) = (std::time::Instant::now(), 0);
    loop {
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        let now = discord.progress();
        if now != seen {
            seen = now;
            (quiet_since, quiet_rounds) = (std::time::Instant::now(), 0);
        } else {
            quiet_rounds += 1;
            if quiet_rounds >= 3 && quiet_since.elapsed() >= QUIET {
                return;
            }
        }
    }
}

/// `/gym` options for the subcommand at `path` (e.g. `["loa", "request"]`) with its `options`.
pub fn gym_options(path: &[&str], options: Value) -> Value {
    path.iter()
        .rev()
        .enumerate()
        .fold(options, |inner, (depth, name)| {
            let kind = if depth == 0 { 1 } else { 2 };
            json!([{ "name": name, "type": kind, "options": inner }])
        })
}

/// A string option.
pub fn string(name: &str, value: &str) -> Value {
    json!({ "name": name, "type": 3, "value": value })
}

/// A user option; the fake resolves the user and member like Discord.
pub fn user(name: &str, id: u64) -> Value {
    json!({ "name": name, "type": 6, "value": id.to_string() })
}

/// An attachment option uploading `filename`; the fake resolves it to a CDN attachment.
pub fn attachment(name: &str, filename: &str) -> Value {
    json!({ "name": name, "type": 11, "value": "", "filename": filename })
}

/// Which background loops `ProofBot` runs next to the commands.
#[derive(Debug, Clone, Copy, Default)]
pub struct Loops {
    pub rollover: bool,
    pub votes: bool,
}

/// The real bot (framework, handlers, serenity client) connected to a fake Discord.
pub struct ProofBot {
    pub discord: FakeDiscord,
    /// The seeded cast's user ids, in cast order.
    pub users: Vec<u64>,
    db_path: PathBuf,
}

impl ProofBot {
    /// Hosts `seeded`'s guild with the cast members at `admins` as administrators, and starts the bot
    /// on a clock starting at `seeded.now`, with the background `loops` it should run.
    pub async fn start(seeded: Seeded, admins: &[usize], loops: Loops) -> Self {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        static RUNS: AtomicUsize = AtomicUsize::new(0);
        let run = RUNS.fetch_add(1, Ordering::Relaxed);
        let name = format!("strive-proof-{}-{run}.db", std::process::id());
        let db_path = std::env::temp_dir().join(name);
        seeded
            .db
            .conn()
            .execute("VACUUM INTO ?1", [db_path.to_string_lossy()])
            .unwrap();
        let clock = Clock::tokio(seeded.now);
        let open = || Data {
            db: Database::new(&db_path).unwrap(),
            clock,
        };
        let members = seeded
            .personas
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let member = Member {
                    name: p.name().to_string(),
                    admin: admins.contains(&i),
                };
                (p.user_id(), member)
            })
            .collect();
        let guild = Guild {
            id: seeded.guild_id,
            channel_id: seeded.channel_id,
            members,
            bot_permissions: permissions::BOT,
        };
        let discord = FakeDiscord::start(guild).await;
        let data = open();
        let framework = poise::Framework::builder()
            .options(commands::options())
            .setup(move |_, _, _| Box::pin(async move { Ok(data) }))
            .build();
        let intents = GatewayIntents::non_privileged() | GatewayIntents::GUILD_MEMBERS;
        let mut client = ClientBuilder::new_with_http(discord.http(), intents)
            .framework(framework)
            .await
            .unwrap();
        if loops.rollover {
            weekly_check::start_weekly_check_task(client.http.clone(), Arc::new(open()));
        }
        if loops.votes {
            votes::start_vote_check_task(client.http.clone(), Arc::new(open()));
        }
        tokio::spawn(async move { client.start().await });
        let bot = Self {
            discord,
            users: seeded.personas.iter().map(|p| p.user_id()).collect(),
            db_path,
        };
        for _ in 0..60 {
            if bot.discord.state().ready {
                break;
            }
            bot.pass(Duration::from_secs(1)).await;
        }
        assert!(
            bot.discord.state().ready,
            "the bot connects within a minute"
        );
        bot.settle().await;
        bot
    }

    pub async fn settle(&self) {
        settle(&self.discord).await;
    }

    /// `user` runs `/gym …` and the bot handles it; returns the interaction token.
    pub async fn gym(&self, user: u64, options: Value) -> String {
        let token = self.discord.gym(user, options);
        self.settle().await;
        token
    }

    pub async fn submit_modal(&self, user: u64, token: &str, fields: &[(&str, &str)]) -> String {
        let token = self.discord.submit_modal(user, token, fields);
        self.settle().await;
        token
    }

    pub async fn click(&self, user: u64, message: u64, custom_id: &str) -> String {
        let token = self.discord.click(user, message, custom_id);
        self.settle().await;
        token
    }

    pub async fn react(&self, user: u64, message: u64, emoji: &str) {
        self.discord.react(user, message, emoji);
        self.settle().await;
    }

    pub async fn unreact(&self, user: u64, message: u64, emoji: &str) {
        self.discord.unreact(user, message, emoji);
        self.settle().await;
    }

    /// Moves the bot's clock and timers forward by `by` in one step; every timer due fires at once.
    /// Use for long gaps with at most one thing due, then `pass` for the moment that matters.
    pub async fn jump(&self, by: Duration) {
        tokio::time::advance(by).await;
        self.settle().await;
    }

    /// Moves the bot's clock and timers forward by `by`, a second at a time, letting the bot finish
    /// whatever falls due in each second before the next.
    pub async fn pass(&self, by: Duration) {
        let mut left = by;
        while !left.is_zero() {
            let step = left.min(Duration::from_secs(1));
            tokio::time::advance(step).await;
            self.settle().await;
            left -= step;
        }
    }

    /// A new connection to the bot's database.
    pub fn db(&self) -> Database {
        Database::new(&self.db_path).unwrap()
    }

    pub fn assert_accepted(&self) {
        let violations = self.discord.violations();
        assert!(
            violations.is_empty(),
            "Discord would reject: {violations:#?}"
        );
    }
}

impl Drop for ProofBot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.db_path);
    }
}

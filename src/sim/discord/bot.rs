use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use poise::serenity_prelude::{ClientBuilder, GuildId};
use serde_json::{Value, json};

use super::{FakeDiscord, Guild, Member, Message};
use crate::db::Database;
use crate::sim::seed::Seeded;
use crate::tasks::gym::{votes, weekly_check};
use crate::util::clock::Clock;
use crate::{Data, commands};

/// How long the fake must see no socket activity before the bot counts as waiting. Loopback
/// delivery takes microseconds; this only covers the kernel handing over connections and bytes.
const QUIET: Duration = Duration::from_millis(25);
/// A round of yields that takes longer than this ran someone's work in between: the bot is busy.
const BUSY_ROUND: Duration = Duration::from_millis(2);

/// Lets the bot run until it waits on input or on a timer: no connection, request or gateway frame
/// reaches the fake for `QUIET` of real time while the bot keeps getting the CPU. A round in which
/// the bot held the thread for `BUSY_ROUND` or longer (rendering, building a TLS client) counts as
/// activity. Never moves the bot's clock.
pub async fn settle(discord: &FakeDiscord) {
    let mut seen = discord.progress();
    let (mut quiet_since, mut quiet_rounds) = (std::time::Instant::now(), 0);
    loop {
        let round = std::time::Instant::now();
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        let now = discord.progress();
        if now != seen || round.elapsed() >= BUSY_ROUND {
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

/// A boolean option.
pub fn boolean(name: &str, value: bool) -> Value {
    json!({ "name": name, "type": 5, "value": value })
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
    /// A text channel other than the bot's.
    pub other_channel: u64,
    db_path: PathBuf,
}

/// (channel, message) ids of the messages the seeded history refers to.
fn history(db: &Database) -> Vec<(u64, u64)> {
    let conn = db.conn();
    let mut statement = conn
        .prepare(
            "SELECT channel_id, message_id FROM gym_logs WHERE message_id IS NOT NULL
             UNION SELECT vote_channel_id, vote_message_id FROM gym_log_disputes
                 WHERE vote_message_id IS NOT NULL
             UNION SELECT vote_channel_id, vote_message_id FROM gym_loa_requests
                 WHERE vote_message_id IS NOT NULL",
        )
        .unwrap();
    statement
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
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
        let other_channel = seeded.channel_id + 1;
        let guild = Guild {
            other_channels: vec![other_channel],
            history: history(&seeded.db),
            ..Guild::new(seeded.guild_id, seeded.channel_id, members)
        };
        let discord = FakeDiscord::start(guild).await;
        let data = open();
        let guild = GuildId::new(seeded.guild_id);
        let framework = poise::Framework::builder()
            .options(commands::options())
            .setup(move |ctx, _, framework| {
                Box::pin(async move {
                    commands::register(ctx, &framework.options().commands, [guild]).await;
                    Ok(data)
                })
            })
            .build();
        let mut client = ClientBuilder::new_with_http(discord.http(), commands::INTENTS)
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
            other_channel,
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

    /// `user` runs `/gym …` in `channel`.
    pub async fn gym_in(&self, user: u64, channel: u64, options: Value) -> String {
        let token = self.discord.gym_in(user, channel, options);
        self.settle().await;
        token
    }

    /// `user` runs `/gym …` in a direct message with the bot, outside any guild.
    pub async fn gym_dm(&self, user: u64, options: Value) -> String {
        let token = self.discord.gym_dm(user, options);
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
        self.pass_every(by, Duration::from_secs(1)).await;
    }

    /// Like `pass`, in steps of `step`: for long stretches where timers only need step precision.
    pub async fn pass_every(&self, by: Duration, step: Duration) {
        let mut left = by;
        while !left.is_zero() {
            let step = left.min(step);
            tokio::time::advance(step).await;
            self.settle().await;
            left -= step;
        }
    }

    /// A new connection to the bot's database.
    pub fn db(&self) -> Database {
        Database::new(&self.db_path).unwrap()
    }

    /// The first column of the first row `sql` returns, if any.
    pub fn one<T: rusqlite::types::FromSql>(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> Option<T> {
        use rusqlite::OptionalExtension;
        self.db()
            .conn()
            .query_row(sql, params, |r| r.get(0))
            .optional()
            .unwrap()
    }

    /// Messages the bot posted in channels (not interaction responses), oldest first.
    pub fn channel_posts(&self) -> Vec<Message> {
        self.discord
            .state()
            .channel_messages()
            .into_iter()
            .cloned()
            .collect()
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

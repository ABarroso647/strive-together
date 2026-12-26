#![cfg(feature = "sim")]
//! Proofs: the real bot (poise framework, handlers, serenity HTTP and gateway client) runs against a
//! fake Discord that rejects what real Discord rejects.

#[path = "proofs/discord.rs"]
mod discord;

use std::time::Duration;

use chrono::{TimeDelta, Utc};
use discord::{FakeDiscord, Link};
use gym_tracker_bot::core::loa::{PROMPT_TIMEOUT_SECS, TIMED_OUT};
use gym_tracker_bot::core::vote::VOTE_EMOJIS;
use gym_tracker_bot::sim::seed::demo_season;
use gym_tracker_bot::util::time::format_datetime;
use gym_tracker_bot::{Data, commands};
use poise::serenity_prelude::{ClientBuilder, GatewayIntents};
use rusqlite::params;
use serde_json::{Value, json};

struct Proof {
    discord: FakeDiscord,
    users: Vec<u64>,
    next_log_id: i64,
}

impl Proof {
    /// Seeds the demo season with its current week moved around the real clock, then starts the
    /// bot's real framework and client against the fake.
    async fn start() -> Self {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let seeded = demo_season();
        let now = Utc::now();
        let next_log_id = {
            let conn = seeded.db.conn();
            conn.execute(
                "UPDATE gym_periods SET start_time = ?1, end_time = ?2 WHERE guild_id = ?3 AND is_current = 1",
                params![
                    format_datetime(&(now - TimeDelta::hours(1))),
                    format_datetime(&(now + TimeDelta::days(6))),
                    seeded.guild_id
                ],
            )
            .unwrap();
            conn.query_row("SELECT MAX(id) + 1 FROM gym_logs", [], |r| r.get(0))
                .unwrap()
        };
        let members = seeded
            .personas
            .iter()
            .map(|p| (p.user_id(), p.name().to_string()))
            .collect();
        let users = seeded.personas.iter().map(|p| p.user_id()).collect();
        let discord = FakeDiscord::start(seeded.guild_id, seeded.channel_id, members);
        let data = Data { db: seeded.db };
        let framework = poise::Framework::builder()
            .options(commands::options())
            .setup(move |_, _, _| Box::pin(async move { Ok(data) }))
            .build();
        let intents = GatewayIntents::non_privileged() | GatewayIntents::GUILD_MEMBERS;
        let mut client = ClientBuilder::new_with_http(discord.http(), intents)
            .framework(framework)
            .await
            .unwrap();
        tokio::spawn(async move { client.start().await });
        discord.wait_for("the bot to connect", |s| s.ready).await;
        Self {
            discord,
            users,
            next_log_id,
        }
    }

    fn assert_discord_accepted_everything(&self) {
        let violations = &self.discord.state().violations;
        assert!(
            violations.is_empty(),
            "Discord would reject: {violations:#?}"
        );
    }
}

/// Moves the bot's clock forward without waiting. Repeated because the bot starts its timer after
/// Discord answers, which the proof can't observe.
async fn skip(by: Duration) {
    tokio::time::pause();
    tokio::time::advance(by).await;
    tokio::time::resume();
}

fn subcommand(name: &str, options: Value) -> Value {
    json!([{ "name": name, "type": 1, "options": options }])
}

fn text(name: &str, value: &str) -> Value {
    json!({ "name": name, "type": 3, "value": value })
}

#[tokio::test]
async fn dispute_reply_links_to_the_vote_it_posted() {
    let proof = Proof::start().await;
    let discord = &proof.discord;
    let (author, disputer) = (proof.users[1], proof.users[2]);
    let log = subcommand(
        "log",
        json!([text("group", "lift"), text("activity_type", "push")]),
    );
    let logged = discord.gym(author, log);
    discord
        .wait_for("the workout reply and its reaction", |s| {
            s.responses(&logged).iter().any(|m| !m.reactions.is_empty())
        })
        .await;
    let workout = proof.next_log_id.to_string();
    let disputed = discord.gym(
        disputer,
        subcommand("dispute", json!([text("workout", &workout)])),
    );
    discord
        .wait_for("the dispute reply", |s| {
            s.responses(&disputed).iter().any(|m| !m.content.is_empty())
        })
        .await;
    proof.assert_discord_accepted_everything();
    let state = discord.state();
    let vote = state
        .channel_messages()
        .last()
        .copied()
        .expect("a vote post");
    assert_eq!(vote.reactions, VOTE_EMOJIS);
    let [reply] = state.responses(&disputed)[..] else {
        panic!("one reply to the dispute");
    };
    assert!(reply.ephemeral);
    assert_eq!(state.links, [Link::Live(vote.id)]);
}

#[tokio::test]
async fn unanswered_loa_prompt_loses_its_buttons() {
    let proof = Proof::start().await;
    let discord = &proof.discord;
    let user = proof.users[1];
    let request =
        json!([{ "name": "loa", "type": 2, "options": subcommand("request", json!([])) }]);
    let asked = discord.gym(user, request);
    discord
        .wait_for("the LOA modal", |s| s.modal(&asked).is_some())
        .await;
    discord.submit_modal(user, &asked, &[("weeks", "1"), ("start_date", "")]);
    let has_buttons = |m: &&discord::Message| m.components != json!([]);
    discord
        .wait_for("the LOA prompt", |s| {
            s.responses(&asked).iter().any(has_buttons)
        })
        .await;
    let timed_out = |s: &discord::State| {
        !s.violations.is_empty() || s.responses(&asked).iter().any(|m| m.content == TIMED_OUT)
    };
    let mut skips = 0;
    while !discord.wait(Duration::from_millis(500), timed_out).await {
        skips += 1;
        assert!(skips <= 20, "the prompt never timed out");
        skip(Duration::from_secs(PROMPT_TIMEOUT_SECS + 1)).await;
    }
    proof.assert_discord_accepted_everything();
    let state = discord.state();
    let [prompt] = state.responses(&asked)[..] else {
        panic!("one prompt for the request");
    };
    assert!(prompt.ephemeral);
    assert_eq!(prompt.content, TIMED_OUT);
    assert_eq!(prompt.components, json!([]));
}

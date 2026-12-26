#![cfg(feature = "sim")]
//! Proofs: the real bot (poise framework, handlers, serenity HTTP and gateway client) runs against a
//! fake Discord that rejects what real Discord rejects.

use std::time::Duration;

use gym_tracker_bot::core::loa::{PROMPT_TIMEOUT_SECS, TIMED_OUT};
use gym_tracker_bot::core::vote::VOTE_EMOJIS;
use gym_tracker_bot::sim::discord::{BOT_ID, Link, ProofBot, gym_options, string};
use gym_tracker_bot::sim::seed::demo_season;
use serde_json::json;

async fn demo() -> ProofBot {
    ProofBot::start(demo_season(), &[0], false).await
}

#[tokio::test(start_paused = true)]
async fn dispute_reply_links_to_the_vote_it_posted() {
    let bot = demo().await;
    let (author, disputer) = (bot.users[1], bot.users[2]);
    let log = json!([string("group", "lift"), string("activity_type", "push")]);
    let logged = bot.gym(author, gym_options(&["log"], log)).await;
    let workout = bot.discord.state().responses(&logged)[0].id as i64;
    let log_id: i64 = bot
        .db()
        .conn()
        .query_row(
            "SELECT id FROM gym_logs WHERE message_id = ?1",
            [workout],
            |r| r.get(0),
        )
        .unwrap();
    let workout = json!([string("workout", &log_id.to_string())]);
    let disputed = bot.gym(disputer, gym_options(&["dispute"], workout)).await;
    bot.assert_accepted();
    let state = bot.discord.state();
    let vote = state
        .channel_messages()
        .last()
        .copied()
        .expect("a vote post");
    assert_eq!(VOTE_EMOJIS.map(|e| vote.reactors(e)), [[BOT_ID], [BOT_ID]]);
    let [reply] = state.responses(&disputed)[..] else {
        panic!("one reply to the dispute");
    };
    assert_eq!(reply.visible_to, Some(disputer));
    assert_eq!(state.links, [Link::Live(vote.id)]);
}

#[tokio::test(start_paused = true)]
async fn unanswered_loa_prompt_loses_its_buttons() {
    let bot = demo().await;
    let user = bot.users[1];
    let asked = bot
        .gym(user, gym_options(&["loa", "request"], json!([])))
        .await;
    bot.submit_modal(user, &asked, &[("weeks", "1"), ("start_date", "")])
        .await;
    assert!(
        !bot.discord.state().responses(&asked)[0]
            .buttons()
            .is_empty()
    );
    bot.pass(Duration::from_secs(PROMPT_TIMEOUT_SECS)).await;
    bot.assert_accepted();
    let state = bot.discord.state();
    let [prompt] = state.responses(&asked)[..] else {
        panic!("one prompt for the request");
    };
    assert_eq!(prompt.visible_to, Some(user));
    assert_eq!(prompt.content, TIMED_OUT);
    assert!(prompt.buttons().is_empty());
}

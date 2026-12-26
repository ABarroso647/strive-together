#![cfg(feature = "sim")]
//! Proofs: the real bot (poise framework, handlers, serenity HTTP and gateway client) runs against a
//! fake Discord that rejects what real Discord rejects.

use std::time::Duration;

use gym_tracker_bot::core::loa::{CANCEL, CONFIRM, CONFIRM_EXTRA, PROMPT_TIMEOUT_SECS, TIMED_OUT};
use gym_tracker_bot::core::reactions::FIRE;
use gym_tracker_bot::core::vote::{VOTE_EMOJIS, VOTE_HOURS};
use gym_tracker_bot::db::gym::queries;
use gym_tracker_bot::sim::discord::{
    BOT_ID, Link, Loops, Message, ProofBot, attachment, gym_options, string, user,
};
use gym_tracker_bot::sim::seed::demo_season;
use rusqlite::{OptionalExtension, ToSql};
use serde_json::{Value, json};

const YES: &str = VOTE_EMOJIS[0];
const NO: &str = VOTE_EMOJIS[1];
const ROLLOVER_LOOP_ONLY: Loops = Loops {
    rollover: true,
    votes: false,
};
const VOTE_LOOP_ONLY: Loops = Loops {
    rollover: false,
    votes: true,
};

async fn demo(loops: Loops) -> ProofBot {
    ProofBot::start(demo_season(), &[0], loops).await
}

fn one<T: rusqlite::types::FromSql>(bot: &ProofBot, sql: &str, args: &[&dyn ToSql]) -> Option<T> {
    bot.db()
        .conn()
        .query_row(sql, args, |r| r.get(0))
        .optional()
        .unwrap()
}

fn as_sql(id: u64) -> i64 {
    id as i64
}

fn channel_posts(bot: &ProofBot) -> Vec<Message> {
    bot.discord
        .state()
        .channel_messages()
        .into_iter()
        .cloned()
        .collect()
}

fn mention(id: u64) -> String {
    format!("<@{id}>")
}

/// `user` logs `activity`; returns the workout reply's message id and the log id it recorded.
async fn log(bot: &ProofBot, by: u64, activity: &str) -> (u64, i64) {
    let options = json!([string("group", "lift"), string("activity_type", activity)]);
    let token = bot.gym(by, gym_options(&["log"], options)).await;
    let reply = bot.discord.state().responses(&token)[0].id;
    let log_id = one(
        bot,
        "SELECT id FROM gym_logs WHERE message_id = ?1",
        &[&as_sql(reply)],
    )
    .expect("the workout was recorded with its message");
    (reply, log_id)
}

/// `by` disputes the workout `log_id`; returns the vote post's message id.
async fn dispute(bot: &ProofBot, by: u64, log_id: i64) -> u64 {
    let options = json!([string("workout", &log_id.to_string())]);
    bot.gym(by, gym_options(&["dispute"], options)).await;
    let vote = channel_posts(bot).last().cloned().expect("a vote post");
    assert_eq!(VOTE_EMOJIS.map(|e| vote.reactors(e)), [[BOT_ID], [BOT_ID]]);
    vote.id
}

fn dispute_status(bot: &ProofBot, vote: u64) -> String {
    let sql = "SELECT status FROM gym_log_disputes WHERE vote_message_id = ?1";
    one(bot, sql, &[&as_sql(vote)]).unwrap()
}

fn logged(bot: &ProofBot, log_id: i64) -> bool {
    one::<i64>(bot, "SELECT id FROM gym_logs WHERE id = ?1", &[&log_id]).is_some()
}

fn voters(bot: &ProofBot, excluded: u64) -> Vec<u64> {
    let db = bot.db();
    let conn = db.conn();
    let guild = bot.discord.state().guild.id;
    queries::get_eligible_voters(&conn, guild, &[excluded]).unwrap()
}

async fn vote(bot: &ProofBot, voters: &[u64], emoji: &str, message: u64) {
    for &voter in voters {
        bot.react(voter, message, emoji).await;
    }
}

#[tokio::test(start_paused = true)]
async fn dispute_votes_remove_or_keep_the_workout() {
    // (✅ votes, ❌ votes, outcome, the workout still counts)
    let cases = [
        (4, 0, "removed", false),
        (0, 4, "kept", true),
        (3, 3, "kept", true),
    ];
    for (yes, no, outcome, kept) in cases {
        let bot = demo(Loops::default()).await;
        let (author, disputer) = (bot.users[1], bot.users[2]);
        let (_, log_id) = log(&bot, author, "push").await;
        let vote_post = dispute(&bot, disputer, log_id).await;
        let eligible = voters(&bot, author);
        assert_eq!(eligible.len(), 6);
        let posts = channel_posts(&bot).len();
        vote(&bot, &eligible[..yes], YES, vote_post).await;
        vote(&bot, &eligible[yes..yes + no], NO, vote_post).await;
        let resolved = channel_posts(&bot);
        let [result] = &resolved[posts..] else {
            panic!(
                "{yes}✅ {no}❌: one result post, got {:?}",
                &resolved[posts..]
            );
        };
        assert!(
            result.content.contains(&mention(author)),
            "{}",
            result.content
        );
        assert_eq!(dispute_status(&bot, vote_post), outcome, "{yes}✅ {no}❌");
        assert_eq!(logged(&bot, log_id), kept, "{yes}✅ {no}❌");
        bot.assert_accepted();
    }
}

#[tokio::test(start_paused = true)]
async fn the_disputed_users_own_vote_is_taken_back() {
    let bot = demo(Loops::default()).await;
    let (author, disputer) = (bot.users[1], bot.users[2]);
    let (_, log_id) = log(&bot, author, "push").await;
    let vote_post = dispute(&bot, disputer, log_id).await;
    bot.react(author, vote_post, YES).await;
    let state = bot.discord.state();
    assert_eq!(state.message(vote_post).unwrap().reactors(YES), [BOT_ID]);
    drop(state);
    assert_eq!(dispute_status(&bot, vote_post), "pending");
    bot.assert_accepted();
}

#[tokio::test(start_paused = true)]
async fn a_dispute_open_at_rollover_is_settled_by_the_rollover() {
    let seeded = demo_season();
    let start = seeded.now;
    let bot = ProofBot::start(seeded, &[0], ROLLOVER_LOOP_ONLY).await;
    let (author, disputer) = (bot.users[1], bot.users[2]);
    let week_end: String = one(
        &bot,
        "SELECT end_time FROM gym_periods WHERE is_current = 1",
        &[],
    )
    .unwrap();
    let week_end = chrono::DateTime::parse_from_rfc3339(&week_end).unwrap();
    let to_last_hour = (week_end.to_utc() - start - chrono::TimeDelta::hours(1))
        .to_std()
        .unwrap();
    bot.jump(to_last_hour).await;
    let (_, log_id) = log(&bot, author, "push").await;
    let vote_post = dispute(&bot, disputer, log_id).await;
    let eligible = voters(&bot, author);
    vote(&bot, &eligible[..2], YES, vote_post).await;
    vote(&bot, &eligible[2..3], NO, vote_post).await;
    assert_eq!(dispute_status(&bot, vote_post), "pending");
    let posts = channel_posts(&bot).len();
    bot.jump(Duration::from_secs(3600)).await;
    bot.pass(Duration::from_secs(60)).await;
    assert_eq!(dispute_status(&bot, vote_post), "removed");
    assert!(!logged(&bot, log_id));
    let after = channel_posts(&bot);
    let rollover = &after[posts..];
    assert!(rollover.len() >= 2, "{rollover:?}");
    assert!(rollover[0].content.contains(&mention(author)));
    assert!(rollover[1..].iter().any(|p| !p.attachments.is_empty()));
    bot.assert_accepted();
}

#[tokio::test(start_paused = true)]
async fn an_expired_dispute_is_closed_with_the_votes_cast() {
    let bot = demo(VOTE_LOOP_ONLY).await;
    let (author, disputer) = (bot.users[1], bot.users[2]);
    let (_, log_id) = log(&bot, author, "push").await;
    let vote_post = dispute(&bot, disputer, log_id).await;
    let eligible = voters(&bot, author);
    vote(&bot, &eligible[..2], YES, vote_post).await;
    vote(&bot, &eligible[2..3], NO, vote_post).await;
    let posts = channel_posts(&bot).len();
    bot.jump(Duration::from_secs(VOTE_HOURS as u64 * 3600 - 60))
        .await;
    assert_eq!(dispute_status(&bot, vote_post), "pending");
    bot.pass(Duration::from_secs(120)).await;
    assert_eq!(dispute_status(&bot, vote_post), "removed");
    assert!(!logged(&bot, log_id));
    assert_eq!(channel_posts(&bot).len(), posts + 1);
    bot.assert_accepted();
}

/// `by` opens the LOA modal and submits `weeks` and `start_date`; returns the command token and
/// the prompt's message id.
async fn request_leave(bot: &ProofBot, by: u64, start_date: &str) -> (String, u64) {
    let token = bot
        .gym(by, gym_options(&["loa", "request"], json!([])))
        .await;
    bot.submit_modal(by, &token, &[("weeks", "1"), ("start_date", start_date)])
        .await;
    let state = bot.discord.state();
    let [prompt] = state.responses(&token)[..] else {
        panic!("one prompt");
    };
    assert_eq!(prompt.visible_to, Some(by));
    let prompt = prompt.id;
    drop(state);
    (token, prompt)
}

fn leave(bot: &ProofBot, by: u64) -> Option<(String, i64, Option<i64>)> {
    bot.db()
        .conn()
        .query_row(
            "SELECT status, weeks, vote_message_id FROM gym_loa_requests WHERE user_id = ?1 ORDER BY id DESC LIMIT 1",
            [as_sql(by)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .unwrap()
}

fn buttons(bot: &ProofBot, prompt: u64) -> Vec<String> {
    bot.discord.state().message(prompt).unwrap().buttons()
}

#[tokio::test(start_paused = true)]
async fn leave_votes_post_after_post_vote_and_settle_by_majority() {
    // (✅ votes, ❌ votes, outcome)
    for (yes, no, outcome) in [(4, 0, "approved"), (3, 3, "denied")] {
        let bot = demo(Loops::default()).await;
        let requester = bot.users[1];
        let (_, prompt) = request_leave(&bot, requester, "").await;
        assert_eq!(buttons(&bot, prompt), [CONFIRM, CANCEL]);
        assert!(channel_posts(&bot).is_empty());
        bot.click(requester, prompt, CONFIRM).await;
        assert!(bot.discord.state().message(prompt).unwrap().deleted);
        let vote_post = channel_posts(&bot).last().cloned().expect("the vote post");
        assert_eq!(
            VOTE_EMOJIS.map(|e| vote_post.reactors(e)),
            [[BOT_ID], [BOT_ID]]
        );
        let (status, _, vote_message) = leave(&bot, requester).unwrap();
        assert_eq!(
            (status.as_str(), vote_message),
            ("pending", Some(as_sql(vote_post.id)))
        );
        let eligible = voters(&bot, requester);
        vote(&bot, &eligible[..yes], YES, vote_post.id).await;
        vote(&bot, &eligible[yes..yes + no], NO, vote_post.id).await;
        let posts = channel_posts(&bot);
        let result = posts.last().unwrap();
        assert!(result.content.contains(&mention(requester)));
        assert_eq!(leave(&bot, requester).unwrap().0, outcome, "{yes}✅ {no}❌");
        bot.assert_accepted();
    }
}

#[tokio::test(start_paused = true)]
async fn a_leave_vote_nobody_answers_is_approved_at_expiry() {
    let bot = demo(VOTE_LOOP_ONLY).await;
    let requester = bot.users[1];
    let (_, prompt) = request_leave(&bot, requester, "").await;
    bot.click(requester, prompt, CONFIRM).await;
    let posts = channel_posts(&bot).len();
    bot.jump(Duration::from_secs(VOTE_HOURS as u64 * 3600 - 60))
        .await;
    assert_eq!(leave(&bot, requester).unwrap().0, "pending");
    bot.pass(Duration::from_secs(120)).await;
    assert_eq!(leave(&bot, requester).unwrap().0, "approved");
    assert_eq!(channel_posts(&bot).len(), posts + 1);
    bot.assert_accepted();
}

#[tokio::test(start_paused = true)]
async fn a_rollover_start_offers_the_extra_week() {
    // A start date on the rollover day falls in two weeks: (button clicked, weeks voted on).
    for (clicked, weeks) in [(CONFIRM_EXTRA, 2), (CONFIRM, 1)] {
        let bot = demo(Loops::default()).await;
        let requester = bot.users[1];
        let (_, prompt) = request_leave(&bot, requester, "2026-12-27").await;
        assert_eq!(buttons(&bot, prompt), [CONFIRM_EXTRA, CONFIRM, CANCEL]);
        bot.click(requester, prompt, clicked).await;
        assert_eq!(leave(&bot, requester).unwrap().1, weeks, "{clicked}");
        bot.assert_accepted();
    }
}

#[tokio::test(start_paused = true)]
async fn cancel_posts_nothing() {
    let bot = demo(Loops::default()).await;
    let requester = bot.users[1];
    let before = leave(&bot, requester);
    let (_, prompt) = request_leave(&bot, requester, "").await;
    bot.click(requester, prompt, CANCEL).await;
    assert!(bot.discord.state().message(prompt).unwrap().deleted);
    assert!(channel_posts(&bot).is_empty());
    assert_eq!(leave(&bot, requester), before);
    bot.assert_accepted();
}

#[tokio::test(start_paused = true)]
async fn only_the_requester_can_answer_the_prompt() {
    let bot = demo(Loops::default()).await;
    let (requester, other) = (bot.users[1], bot.users[2]);
    let before = leave(&bot, requester);
    let (_, prompt) = request_leave(&bot, requester, "").await;
    let forged = bot.discord.forge_click(other, prompt, CONFIRM);
    bot.pass(Duration::from_secs(4)).await;
    assert!(channel_posts(&bot).is_empty());
    assert_eq!(leave(&bot, requester), before);
    let unanswered = forged.trim_start_matches("token-");
    let ignored = format!("interaction {unanswered} was never acknowledged");
    assert_eq!(bot.discord.violations(), std::slice::from_ref(&ignored));
    bot.click(requester, prompt, CONFIRM).await;
    assert_eq!(channel_posts(&bot).len(), 1);
    assert_eq!(bot.discord.violations(), [ignored]);
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_prompt_loses_its_buttons() {
    let bot = demo(Loops::default()).await;
    let requester = bot.users[1];
    let (_, prompt) = request_leave(&bot, requester, "").await;
    bot.pass(Duration::from_secs(PROMPT_TIMEOUT_SECS)).await;
    let state = bot.discord.state();
    let prompt = state.message(prompt).unwrap();
    assert_eq!(prompt.content, TIMED_OUT);
    assert!(prompt.buttons().is_empty());
    drop(state);
    bot.assert_accepted();
}

#[tokio::test(start_paused = true)]
async fn dispute_reply_links_to_the_vote_it_posted() {
    let bot = demo(Loops::default()).await;
    let (author, disputer) = (bot.users[1], bot.users[2]);
    let (_, log_id) = log(&bot, author, "push").await;
    let options = json!([string("workout", &log_id.to_string())]);
    let token = bot.gym(disputer, gym_options(&["dispute"], options)).await;
    bot.assert_accepted();
    let state = bot.discord.state();
    let vote = state
        .channel_messages()
        .last()
        .copied()
        .expect("a vote post");
    let [reply] = state.responses(&token)[..] else {
        panic!("one reply to the dispute");
    };
    assert_eq!(reply.visible_to, Some(disputer));
    assert_eq!(state.links, [Link::Live(vote.id)]);
}

#[tokio::test(start_paused = true)]
async fn a_tagged_photo_log_is_posted_reacted_and_recorded() {
    let bot = demo(Loops::default()).await;
    let (author, partner) = (bot.users[1], bot.users[3]);
    let options = json!([
        string("group", "lift"),
        string("activity_type", "push"),
        user("user2", partner),
        attachment("image", "bench.png"),
    ]);
    let token = bot.gym(author, gym_options(&["log"], options)).await;
    bot.assert_accepted();
    let state = bot.discord.state();
    let [reply] = state.responses(&token)[..] else {
        panic!("one workout reply");
    };
    assert_eq!(reply.visible_to, None);
    assert_eq!(reply.reactors(FIRE), [BOT_ID]);
    for id in [author, partner] {
        assert!(reply.content.contains(&mention(id)), "{}", reply.content);
    }
    let reply = reply.id;
    drop(state);
    let logged_users: Vec<i64> = bot
        .db()
        .conn()
        .prepare("SELECT user_id FROM gym_logs WHERE message_id = ?1 ORDER BY user_id")
        .unwrap()
        .query_map([as_sql(reply)], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut expected = vec![as_sql(author), as_sql(partner)];
    expected.sort_unstable();
    assert_eq!(logged_users, expected);
    let photo: String = one(
        &bot,
        "SELECT filename FROM gym_log_attachments WHERE message_id = ?1",
        &[&as_sql(reply)],
    )
    .expect("the photo is recorded with the workout");
    assert_eq!(photo, "bench.png");
}

#[tokio::test(start_paused = true)]
async fn log_past_and_season_list_reply_in_the_channel() {
    let weeks_ago = json!({ "name": "weeks_ago", "type": 4, "value": 1 });
    let cases: [(&[&str], Value); 2] = [
        (
            &["log_past"],
            json!([
                string("group", "lift"),
                string("activity_type", "pull"),
                weeks_ago
            ]),
        ),
        (&["season", "list"], json!([])),
    ];
    for (path, options) in cases {
        let bot = demo(Loops::default()).await;
        let by = bot.users[1];
        let logs: i64 = one(&bot, "SELECT COUNT(*) FROM gym_logs", &[]).unwrap();
        let token = bot.gym(by, gym_options(path, options)).await;
        bot.assert_accepted();
        let state = bot.discord.state();
        let [reply] = state.responses(&token)[..] else {
            panic!("{path:?}: one reply");
        };
        assert_eq!(reply.visible_to, None, "{path:?}");
        drop(state);
        let after: i64 = one(&bot, "SELECT COUNT(*) FROM gym_logs", &[]).unwrap();
        assert_eq!(after - logs, i64::from(path == ["log_past"]), "{path:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_user_error_is_answered_only_to_that_user() {
    let bot = demo(Loops::default()).await;
    let by = bot.users[1];
    let logs: i64 = one(&bot, "SELECT COUNT(*) FROM gym_logs", &[]).unwrap();
    let options = json!([string("group", "lift"), string("activity_type", "yoga")]);
    let token = bot.gym(by, gym_options(&["log"], options)).await;
    bot.assert_accepted();
    let state = bot.discord.state();
    let [reply] = state.responses(&token)[..] else {
        panic!("one error reply");
    };
    assert_eq!(reply.visible_to, Some(by));
    assert!(state.channel_messages().is_empty());
    drop(state);
    assert_eq!(
        one::<i64>(&bot, "SELECT COUNT(*) FROM gym_logs", &[]),
        Some(logs)
    );
}

#[tokio::test(start_paused = true)]
async fn only_admins_can_start_or_end_a_season() {
    for subcommand in ["new", "end"] {
        let bot = demo(Loops::default()).await;
        let (admin, member) = (bot.users[0], bot.users[1]);
        let current = "SELECT id FROM gym_seasons WHERE is_current = 1";
        let season: Option<i64> = one(&bot, current, &[]);
        let refused = bot
            .gym(member, gym_options(&["season", subcommand], json!([])))
            .await;
        bot.pass(Duration::from_secs(4)).await;
        let id = refused.trim_start_matches("token-");
        let ignored = format!("interaction {id} was never acknowledged");
        let violations = bot.discord.violations();
        assert_eq!(violations, std::slice::from_ref(&ignored), "{subcommand}");
        assert!(bot.discord.state().responses(&refused).is_empty());
        assert!(channel_posts(&bot).is_empty());
        assert_eq!(one::<i64>(&bot, current, &[]), season, "{subcommand}");
        let allowed = bot
            .gym(admin, gym_options(&["season", subcommand], json!([])))
            .await;
        assert_eq!(bot.discord.state().responses(&allowed).len(), 1);
        assert_ne!(one::<i64>(&bot, current, &[]), season, "{subcommand}");
        assert_eq!(bot.discord.violations(), [ignored]);
    }
}

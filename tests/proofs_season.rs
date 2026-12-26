#![cfg(feature = "sim")]
//! Proofs for closing seasons: the real bot against the fake Discord, seeded with the demo season
//! (Szn 3, 17 completed weeks, a current week that started 5 minutes ago).

use chrono::Duration as Span;
use gym_tracker_bot::core::season;
use gym_tracker_bot::db::gym::queries;
use gym_tracker_bot::sim::discord::{Loops, Message, ProofBot, boolean, gym_options};
use gym_tracker_bot::sim::seed::demo_season;
use gym_tracker_bot::util::time::format_datetime;
use serde_json::json;

/// The wrapped: a lead-in tagging the participants, then one post per image.
const WRAPPED_IMAGES: usize = 8;
const CLOSING: &str = "Szn 3";

/// `by` runs `/gym season {subcommand} include_current_week:{include}`; returns the token.
async fn close(bot: &ProofBot, by: u64, subcommand: &str, include: bool) -> String {
    let options = json!([boolean("include_current_week", include)]);
    bot.gym(by, gym_options(&["season", subcommand], options))
        .await
}

fn season_id(bot: &ProofBot, name: &str) -> Option<i64> {
    bot.one("SELECT id FROM gym_seasons WHERE name = ?1", &[&name])
}

/// Asserts `posts` end with a wrapped: a lead-in without files, then one image per post.
fn assert_wrapped_last(posts: &[Message]) {
    assert!(posts.len() > WRAPPED_IMAGES, "{posts:#?}");
    let wrapped = &posts[posts.len() - WRAPPED_IMAGES - 1..];
    assert!(
        wrapped[0].attachments.is_empty(),
        "{:?}",
        wrapped[0].content
    );
    for post in &wrapped[1..] {
        assert_eq!(post.attachments.len(), 1, "{}", post.content);
    }
}

#[tokio::test(start_paused = true)]
async fn closing_a_season_with_or_without_the_current_week() {
    // (subcommand, include_current_week, season that follows)
    let cases = [
        ("new", false, Some("Szn 4")),
        ("new", true, Some("Szn 4")),
        ("end", false, None),
        ("end", true, None),
    ];
    for (subcommand, include, next) in cases {
        let case = format!("{subcommand} include_current_week:{include}");
        let seeded = demo_season();
        let week_start = seeded.now - Span::minutes(5);
        let bot = ProofBot::start(seeded, &[0], Loops::default()).await;
        let (admin, guild) = (bot.users[0], bot.discord.state().guild.id);
        let closing = season_id(&bot, CLOSING).unwrap();
        let weeks_before =
            queries::get_completed_period_count(&bot.db().conn(), guild, Some(closing)).unwrap();
        let token = close(&bot, admin, subcommand, include).await;
        bot.assert_accepted();
        {
            let state = bot.discord.state();
            let [reply] = state.responses(&token)[..] else {
                panic!("{case}: one reply");
            };
            assert_eq!(reply.visible_to, None, "{case}");
            assert!(reply.content.contains(CLOSING), "{case}: {}", reply.content);
        }
        let posts = bot.channel_posts();
        assert_wrapped_last(&posts);
        let summary_posts = posts.len() - WRAPPED_IMAGES - 1;
        assert_eq!(
            summary_posts > 0,
            include,
            "{case}: week summary before the wrapped"
        );

        let weeks =
            queries::get_completed_period_count(&bot.db().conn(), guild, Some(closing)).unwrap();
        assert_eq!(weeks, weeks_before + i32::from(include), "{case}");
        let ended: String = bot
            .one(
                "SELECT end_time FROM gym_seasons WHERE id = ?1",
                &[&closing],
            )
            .unwrap();
        let current_week_start: String = bot
            .one(
                "SELECT start_time FROM gym_periods WHERE is_current = 1",
                &[],
            )
            .unwrap();
        assert_eq!(
            ended, current_week_start,
            "{case}: the season ends where the current week starts"
        );
        let closed_early = ended != format_datetime(&week_start);
        assert_eq!(closed_early, include, "{case}: {ended}");
        let current: Option<String> =
            bot.one("SELECT name FROM gym_seasons WHERE is_current = 1", &[]);
        assert_eq!(current.as_deref(), next, "{case}");
        let week_season: Option<i64> = bot
            .one(
                "SELECT season_id FROM gym_periods WHERE is_current = 1",
                &[],
            )
            .flatten();
        assert_eq!(week_season, next.and_then(|n| season_id(&bot, n)), "{case}");
    }
}

#[tokio::test(start_paused = true)]
async fn season_list_shows_the_closed_season_with_its_end() {
    let bot = ProofBot::start(demo_season(), &[0], Loops::default()).await;
    let (admin, member, guild) = (bot.users[0], bot.users[1], bot.discord.state().guild.id);
    close(&bot, admin, "end", false).await;
    let token = bot
        .gym(member, gym_options(&["season", "list"], json!([])))
        .await;
    bot.assert_accepted();
    let ended: String = bot
        .one(
            "SELECT end_time FROM gym_seasons WHERE name = ?1",
            &[&CLOSING],
        )
        .unwrap();
    let state = bot.discord.state();
    let [reply] = state.responses(&token)[..] else {
        panic!("one list reply");
    };
    assert_eq!(reply.visible_to, None);
    assert_eq!(
        reply.content,
        season::list(&bot.db().conn(), guild).unwrap()
    );
    let line = reply
        .content
        .lines()
        .find(|l| l.contains(CLOSING))
        .expect("the closed season is listed");
    assert!(line.contains(&ended[..10]), "{line}");
}

#[tokio::test(start_paused = true)]
async fn only_admins_can_start_or_end_a_season() {
    for subcommand in ["new", "end"] {
        let bot = ProofBot::start(demo_season(), &[0], Loops::default()).await;
        let (admin, member) = (bot.users[0], bot.users[1]);
        let current = "SELECT id FROM gym_seasons WHERE is_current = 1";
        let season: Option<i64> = bot.one(current, &[]);
        let refused = close(&bot, member, subcommand, false).await;
        bot.assert_accepted();
        {
            let state = bot.discord.state();
            let [refusal] = state.responses(&refused)[..] else {
                panic!("{subcommand}: one refusal");
            };
            assert_eq!(refusal.visible_to, Some(member), "{subcommand}");
            assert_eq!(
                refusal.content,
                gym_tracker_bot::core::MISSING_PERMISSIONS_MESSAGE,
                "{subcommand}"
            );
            assert!(state.channel_messages().is_empty(), "{subcommand}");
        }
        assert_eq!(bot.one::<i64>(current, &[]), season, "{subcommand}");
        let allowed = close(&bot, admin, subcommand, false).await;
        assert_eq!(bot.discord.state().responses(&allowed).len(), 1);
        assert_ne!(bot.one::<i64>(current, &[]), season, "{subcommand}");
        bot.assert_accepted();
    }
}

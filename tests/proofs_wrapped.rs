#![cfg(feature = "sim")]
//! Proofs for the season wrapped the bot posts when a season closes: where it goes, how the
//! lead-in tags a large cast, the upload limits, and the hyped workout's photo.

use std::collections::BTreeSet;

use gym_tracker_bot::core::reactions::FIRE;
use gym_tracker_bot::core::wrapped::{Hyped, Wrapped, stats};
use gym_tracker_bot::sim::DEMO_SEED;
use gym_tracker_bot::sim::discord::{
    DEFAULT_UPLOADS, Loops, MAX_CONTENT_CHARS, Message, ProofBot, boolean, gym_options,
};
use gym_tracker_bot::sim::seed::{Seeded, demo_season, demo_season_with};
use serde_json::json;

const WRAPPED_IMAGES: usize = 8;
/// Enough participants that their mentions overflow one 2000-character message, and that
/// fetching each of them takes longer than the 3 seconds Discord waits for an answer.
const LARGE_CAST: usize = 100;

/// `/gym season end include_current_week:false` by the admin, in `channel`.
async fn end_season(bot: &ProofBot, channel: u64) -> String {
    let options = json!([boolean("include_current_week", false)]);
    bot.gym_in(
        bot.users[0],
        channel,
        gym_options(&["season", "end"], options),
    )
    .await
}

fn closing_season(seeded: &Seeded) -> i64 {
    seeded
        .db
        .conn()
        .query_row("SELECT id FROM gym_seasons WHERE is_current = 1", [], |r| {
            r.get(0)
        })
        .unwrap()
}

/// The user ids a post tags.
fn mentions(content: &str) -> Vec<u64> {
    content
        .split("<@")
        .skip(1)
        .filter_map(|rest| rest.split('>').next()?.parse().ok())
        .collect()
}

/// The lead-in posts (no files) before the first image post.
fn lead_ins(posts: &[Message]) -> &[Message] {
    let first_image = posts
        .iter()
        .position(|p| !p.attachments.is_empty())
        .expect("the wrapped has images");
    &posts[..first_image]
}

#[tokio::test(start_paused = true)]
async fn the_wrapped_goes_to_the_gym_channel_wherever_the_season_is_closed() {
    for elsewhere in [false, true] {
        let bot = ProofBot::start(demo_season(), &[0], Loops::default()).await;
        let gym = bot.discord.state().guild.channel_id;
        let channel = if elsewhere { bot.other_channel } else { gym };
        let token = end_season(&bot, channel).await;
        bot.assert_accepted();
        let state = bot.discord.state();
        let [reply] = state.responses(&token)[..] else {
            panic!("one reply");
        };
        assert_eq!(reply.channel_id, channel);
        assert_eq!(reply.visible_to, None);
        let points_to_gym = reply.content.contains(&format!("<#{gym}>"));
        assert_eq!(points_to_gym, elsewhere, "{}", reply.content);
        let posts = state.channel_messages();
        assert_eq!(posts.len(), 1 + WRAPPED_IMAGES, "elsewhere: {elsewhere}");
        assert!(
            posts.iter().all(|p| p.channel_id == gym),
            "elsewhere: {elsewhere}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_large_cast_is_answered_in_time_and_tagged_across_lead_ins() {
    let seeded = demo_season_with(DEMO_SEED, LARGE_CAST);
    let (guild, season) = (seeded.guild_id, closing_season(&seeded));
    let participants: BTreeSet<u64> = stats::participants(&seeded.db.conn(), guild, season)
        .unwrap()
        .into_iter()
        .collect();
    let bot = ProofBot::start(seeded, &[0], Loops::default()).await;
    let gym = bot.discord.state().guild.channel_id;
    end_season(&bot, gym).await;
    bot.assert_accepted();
    let posts = bot.channel_posts();
    let lead_ins = lead_ins(&posts);
    assert!(lead_ins.len() > 1, "{} lead-in posts", lead_ins.len());
    for post in lead_ins {
        assert!(post.content.chars().count() <= MAX_CONTENT_CHARS);
    }
    let tagged: Vec<u64> = lead_ins.iter().flat_map(|p| mentions(&p.content)).collect();
    assert_eq!(
        tagged.len(),
        participants.len(),
        "each participant tagged once"
    );
    assert_eq!(tagged.into_iter().collect::<BTreeSet<_>>(), participants);
    assert_eq!(posts.len(), lead_ins.len() + WRAPPED_IMAGES);
    for post in &posts[lead_ins.len()..] {
        let sizes: Vec<usize> = post.attachments.iter().map(|a| a.bytes.len()).collect();
        assert!(
            sizes.iter().all(|s| *s <= DEFAULT_UPLOADS.per_file),
            "{sizes:?}"
        );
        assert!(
            sizes.iter().sum::<usize>() <= DEFAULT_UPLOADS.per_request,
            "{sizes:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_hyped_workout_shows_its_photo_or_goes_on_without_it() {
    let mut drawn = Vec::new();
    // (photo still on the CDN, status of its download)
    for (available, download) in [(true, 200), (false, 404)] {
        let seeded = demo_season();
        let season = closing_season(&seeded);
        let wrapped = Wrapped::load(&seeded.db.conn(), season, &seeded.people)
            .unwrap()
            .unwrap();
        let hyped: Hyped = wrapped.hyped.expect("a hyped workout");
        let photo = hyped
            .photo_url
            .clone()
            .expect("the hyped workout has a photo");
        let bot = ProofBot::start(seeded, &[0], Loops::default()).await;
        if !available {
            bot.discord.lose_attachment(&photo);
        }
        let gym = bot.discord.state().guild.channel_id;
        end_season(&bot, gym).await;
        bot.assert_accepted();
        let downloads: Vec<u16> = bot
            .discord
            .state()
            .requests
            .iter()
            .filter(|r| r.path.starts_with("/cdn/"))
            .map(|r| r.status)
            .collect();
        assert_eq!(downloads, [download], "available: {available}");
        let posts = bot.channel_posts();
        assert_eq!(posts.len(), 1 + WRAPPED_IMAGES, "available: {available}");
        let hyped_post = posts
            .iter()
            .find(|p| p.content.contains(FIRE) && mentions(&p.content) == [hyped.user_id])
            .expect("the hyped workout's post");
        drawn.push(hyped_post.attachments[0].bytes.clone());
    }
    assert_ne!(drawn[0], drawn[1], "the photo changes the hyped image");
}

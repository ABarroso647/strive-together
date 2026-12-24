#![cfg(feature = "sim")]

use chrono::{DateTime, TimeZone, Utc};
use gym_tracker_bot::core::Post;
use gym_tracker_bot::sim::{Driver, Event, scenarios};

fn history(name: &str) -> (Box<dyn Driver>, Vec<Event>) {
    let scenario = scenarios().into_iter().find(|s| s.name == name).unwrap();
    let driver = (scenario.build)();
    let events = driver.history().to_vec();
    (driver, events)
}

fn post_at<'a>(events: &'a [Event], start: usize, needle: &str) -> (usize, &'a Post) {
    let found = events[start..]
        .iter()
        .enumerate()
        .find_map(|(i, e)| match e {
            Event::Post { post, .. } if post.content.contains(needle) => Some((start + i, post)),
            _ => None,
        });
    found.unwrap_or_else(|| panic!("missing post {needle}"))
}

fn mentioned(driver: &dyn Driver, content: &str) -> Vec<String> {
    content
        .split("<@")
        .skip(1)
        .filter_map(|s| s.split_once('>'))
        .filter_map(|(id, _)| id.parse().ok())
        .filter_map(|id| driver.mention(id))
        .collect()
}

fn at(month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, month, day, hour, minute, 0)
        .unwrap()
}

fn clock(event: &Event) -> Option<DateTime<Utc>> {
    match event {
        Event::Clock(at) => Some(*at),
        _ => None,
    }
}

fn has(events: &[Event], text: &str) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Post { post, .. } if post.content.contains(text)))
}

#[test]
fn scenarios_run_their_scripts() {
    let (driver, events) = history("week-in-the-life");
    assert_eq!(clock(&events[0]), Some(at(12, 20, 12, 5)));
    assert_eq!(driver.users().len(), 7);
    assert!(has(&events, "💪 **push**"));
    assert!(has(&events, "Retroactively logged **pull** for "));
    assert!(has(&events, "week of 2026-12-13 to 2026-12-20."));
    assert!(events.iter().any(
        |e| matches!(e, Event::Ephemeral { text, .. } if text.starts_with("Activity type 'yoga'"))
    ));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Reaction { added: true, .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Reaction { added: false, .. }))
    );
    let roll = events
        .iter()
        .position(|e| clock(e) == Some(at(12, 27, 12, 0)))
        .unwrap();
    let (_, weekly) = post_at(&events, roll, "**Weekly Summary — Dec 20 to Dec 27**");
    assert_eq!(mentioned(&*driver, &weekly.content), driver.users());
    assert_eq!(weekly.files[0].name, "weekly_summary.png");
    assert_eq!(
        post_at(&events, roll, "**Szn 3 Stats — totals through Dec 27**")
            .1
            .files[0]
            .name,
        "season_stats.png"
    );

    let (driver, events) = history("season-end");
    let admin = driver.users()[0].clone();
    let denied = events.windows(2).any(|p| matches!(
        (&p[0], &p[1]),
        (Event::Command { user, line }, Event::Ephemeral { user: seen, text })
            if user != &admin && line == "/gym season end" && seen == user && text == "The application did not respond"
    ));
    assert!(denied);
    let cmd = events.iter().position(|e| matches!(e, Event::Command { user, line } if user == &admin && line == "/gym season end")).unwrap();
    let (summary, _) = post_at(&events, cmd + 1, "**Weekly Summary — Dec 20 to Dec 27**");
    let (stats, _) = post_at(&events, cmd + 1, "**Szn 3 Stats — totals through Dec 27**");
    let (reply, _) = post_at(
        &events,
        cmd + 1,
        "**Szn 3** has ended and its final week has been posted.",
    );
    assert!(summary < stats && stats < reply);
    let (list, post) = post_at(&events, cmd, "• **Szn 3** — 2026-08-23 to 2026-12-20");
    assert!(!post.content.contains("*(current)*"));
    assert!(
        post_at(&events, list, "💪 **run**")
            .1
            .content
            .contains("<@")
    );

    let (driver, events) = history("season-new");
    let _ = post_at(
        &events,
        0,
        "**Szn 3** has ended. **Szn 4** is now active — the current week carries over.",
    );
    assert!(
        post_at(&events, 0, "• **Szn 4** — 2026-12-20 to now *(current)*")
            .1
            .content
            .contains("• **Szn 3** — 2026-08-23 to 2026-12-20\n")
    );
    let (_, push) = post_at(&events, 0, "💪 **push**");
    assert_eq!(push.react_with, ["🔥"]);
    assert_eq!(push.files[0].name, "incline.png");
    let roll = events
        .iter()
        .position(|e| clock(e) == Some(at(12, 27, 12, 0)))
        .unwrap();
    let (_, weekly) = post_at(&events, roll, "**Weekly Summary — Dec 20 to Dec 27**");
    assert_eq!(mentioned(&*driver, &weekly.content), driver.users());
    post_at(&events, roll, "**Szn 4 Stats — totals through Dec 27**");
}

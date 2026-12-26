#![cfg(feature = "sim")]

use chrono::{DateTime, Utc};
use gym_tracker_bot::core::respond::Visibility;
use gym_tracker_bot::core::season;
use gym_tracker_bot::core::wrapped::posts as captions;
use gym_tracker_bot::core::{FileKind, MISSING_PERMISSIONS_MESSAGE};
use gym_tracker_bot::db::gym::queries as q;
use gym_tracker_bot::sim::testing::{at, mentioned, post_at};
use gym_tracker_bot::sim::{Driver, Event, Sim, scenarios};
use gym_tracker_bot::util::time::format_datetime;
use rusqlite::params;

fn history(name: &str) -> (Sim, Vec<Event>) {
    let driver = (scenarios()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap()
        .build)();
    let events = driver.history().to_vec();
    (driver, events)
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

fn needle_index(events: &[Event], needle: &str) -> usize {
    events
        .iter()
        .position(|e| matches!(e, Event::Post { post, .. } if post.content.contains(needle)))
        .unwrap_or_else(|| panic!("missing post {needle}"))
}

#[test]
fn scenarios_run_their_scripts() {
    let rollover = |events: &[Event]| {
        events
            .iter()
            .position(|e| clock(e) == Some(at(12, 27, 12, 0)))
            .expect("rollover")
    };
    let (driver, events) = history("week-in-the-life");
    assert_eq!(clock(&events[0]), Some(at(12, 20, 12, 5)));
    assert_eq!(driver.users().len(), 7);
    for needle in [
        "💪 **push**",
        "Retroactively logged **pull** for ",
        "week of 2026-12-13 to 2026-12-20.",
    ] {
        assert!(has(&events, needle), "{needle}");
    }
    assert!(events.iter().any(
        |e| matches!(e, Event::Ephemeral { text, .. } if text.starts_with("Activity type 'yoga'"))
    ));
    for added in [true, false] {
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Reaction { added: a, .. } if *a == added))
        );
    }
    let roll = rollover(&events);
    let (_, weekly) = post_at(&events, roll, "**Weekly Summary — Dec 20 to Dec 27**");
    assert_eq!(mentioned(&driver, &weekly.content), driver.users());
    assert_eq!(weekly.files[0].name, "weekly_summary.png");
    assert_eq!(weekly.files[0].kind, FileKind::Attachment);
    assert_eq!(
        post_at(&events, roll, "**Szn 3 Stats — totals through Dec 27**")
            .1
            .files[0]
            .name,
        "season_stats.png"
    );

    let (driver, events) = history("season-end");
    let admin = driver.users()[0].clone();
    let denied = |p: &[Event]| matches!((&p[0], &p[1]), (Event::Command { user, line, deferred: None }, Event::Ephemeral { user: seen, text }) if user != &admin && line == "/gym season end include_current_week:true" && seen == user && text == MISSING_PERMISSIONS_MESSAGE);
    assert!(events.windows(2).any(denied));
    let cmd = events.iter().position(|e| matches!(e, Event::Command { user, line, deferred: Some(Visibility::Public) } if user == &admin && line == "/gym season end include_current_week:true")).unwrap();
    let pos = |needle| post_at(&events, cmd + 1, needle).0;
    let (reply, summary, stats, wrapped) = (
        pos(season::text::SUMMARY_BELOW),
        pos("**Weekly Summary — Dec 20 to Dec 20**"),
        pos("**Szn 3 Stats — totals through Dec 20**"),
        pos(&captions::headline("Szn 3")),
    );
    assert!(reply < summary && summary < stats && stats < wrapped);
    let (list, post) = post_at(&events, cmd, "• **Szn 3** — 2026-08-23 to 2026-12-20");
    assert!(!post.content.contains("*(current)*"));
    assert!(
        post_at(&events, list, "💪 **run**")
            .1
            .content
            .contains("<@")
    );

    let (driver, events) = history("season-new");
    let (_, ended) = post_at(&events, 0, &season::text::ended("Szn 3"));
    assert!(
        ended
            .content
            .contains(&season::text::counts_toward("Szn 4"))
    );
    assert!(has(&events, "• **Szn 4** — 2026-12-20 to now *(current)*"));
    assert!(
        post_at(&events, 0, "• **Szn 4** — 2026-12-20 to now *(current)*")
            .1
            .content
            .contains("• **Szn 3** — 2026-08-23 to 2026-12-20\n")
    );
    let (_, push) = post_at(&events, 0, "💪 **push**");
    assert_eq!(push.react_with, ["🔥"]);
    assert_eq!(push.files[0].name, "incline.png");
    assert!(
        push.content
            .contains("[📷](https://cdn.discordapp.com/attachments/")
    );
    assert_eq!(push.files[0].kind, FileKind::LinkPreview);
    let roll = rollover(&events);
    let (_, weekly) = post_at(&events, roll, "**Weekly Summary — Dec 20 to Dec 27**");
    assert_eq!(mentioned(&driver, &weekly.content), driver.users());
    post_at(&events, roll, "**Szn 4 Stats — totals through Dec 27**");
}

#[test]
fn dispute_vote_scenario_removes_keeps_and_rolls_over() {
    let (sim, events) = history("dispute-vote");
    let names = sim.users();
    let p = sim.cast();
    let (p1, p2, p3) = (p[1].user_id(), p[2].user_id(), p[3].user_id());

    let disputes: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            Event::Post { id, post, .. } if post.content.contains("🚩 **Workout Disputed**") => {
                Some((i, *id, post))
            }
            _ => None,
        })
        .collect();
    assert_eq!(disputes.len(), 3);
    for (_, _, post) in &disputes {
        assert_eq!(post.react_with, ["✅", "❌"]);
    }
    let first_vote_id = disputes[0].1;
    let ineligible: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Reaction {
                user,
                emoji,
                post_id,
                added,
            } if user == &names[1] && emoji == "✅" && *post_id == first_vote_id => Some(*added),
            _ => None,
        })
        .collect();
    assert_eq!(ineligible, [true, false]);

    let removed_push = format!(
        "🗑️ **Workout Removed** (4 to remove, 0 to keep) — **push** by <@{p1}> no longer counts."
    );
    let kept_pull =
        format!("💪 **Workout Kept** (3 to remove, 3 to keep) — **pull** by <@{p2}> still counts.");
    let removed_legs = format!(
        "🗑️ **Workout Removed** (2 to remove, 1 to keep) — **legs** by <@{p3}> no longer counts."
    );
    assert!(has(&events, &removed_push));
    assert!(has(&events, &kept_pull));
    assert!(has(&events, &removed_legs));
    let roll = events
        .iter()
        .position(|e| clock(e) == Some(at(12, 27, 12, 0)))
        .unwrap();
    let legs = needle_index(&events, &removed_legs);
    let summary = needle_index(&events, "**Weekly Summary — Dec 20 to Dec 27**");
    assert!(roll < legs && legs < summary);

    let conn = sim.seeded().db.conn();
    let guild = sim.seeded().guild_id;
    let previous: i64 = conn
        .query_row(
            "SELECT id FROM gym_periods WHERE guild_id = ?1 AND start_time = ?2",
            params![guild, format_datetime(&at(12, 20, 12, 0))],
            |row| row.get(0),
        )
        .unwrap();
    let logs = |user: u64, activity: &str| -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM gym_logs WHERE guild_id = ?1 AND period_id = ?2 AND user_id = ?3 AND activity_type = ?4",
            params![guild, previous, user, activity],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        (logs(p1, "push"), logs(p2, "pull"), logs(p3, "legs")),
        (0, 1, 0)
    );
    let totals = |user: u64| -> i64 {
        conn.query_row(
            "SELECT total_count FROM gym_period_results WHERE period_id = ?1 AND user_id = ?2",
            params![previous, user],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!((totals(p1), totals(p2), totals(p3)), (0, 1, 0));
    let remaining_messages: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM gym_log_messages WHERE period_id = ?1",
            [previous],
            |row| row.get(0),
        )
        .unwrap();
    let remaining_photos: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM gym_log_attachments a JOIN gym_log_messages m ON m.message_id = a.message_id WHERE m.period_id = ?1",
            [previous],
            |row| row.get(0),
        )
        .unwrap();
    let remaining_fires: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM gym_log_reactions r JOIN gym_log_messages m ON m.message_id = r.message_id WHERE m.period_id = ?1",
            [previous],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        (remaining_messages, remaining_photos, remaining_fires),
        (1, 1, 0)
    );
}

#[test]
fn loa_vote_scenario_approves_denies_and_auto_approves() {
    let (sim, events) = history("loa-vote");
    let p = sim.cast();
    let (p1, p2, p3) = (p[1].user_id(), p[2].user_id(), p[3].user_id());
    let votes: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            Event::Post { id, post, .. }
                if post.content.contains("🏖️ **Leave of Absence Request**") =>
            {
                Some((i, *id, post))
            }
            _ => None,
        })
        .collect();
    assert_eq!(votes.len(), 3);
    for (_, _, post) in &votes {
        assert_eq!(post.react_with, ["✅", "❌"]);
    }
    let approved =
        format!("✅ **LOA Approved** (4 for, 0 against) — <@{p1}>'s 1-week leave is granted");
    let denied =
        format!("❌ **LOA Denied** (3 for, 3 against) — <@{p2}>'s leave request did not pass.");
    let auto = format!(
        "✅ **LOA Approved** (no votes cast — auto-approved) — <@{p3}>'s 1-week leave is granted"
    );
    assert!(has(&events, &approved));
    assert!(has(&events, &denied));
    assert!(has(&events, &auto));
    let auto_post = needle_index(&events, &auto);
    let roll = events
        .iter()
        .position(|e| clock(e) == Some(at(12, 27, 12, 0)))
        .unwrap();
    let summary = needle_index(&events, "**Weekly Summary — Dec 20 to Dec 27**");
    assert!(auto_post < roll && roll < summary);

    let conn = sim.seeded().db.conn();
    let guild = sim.seeded().guild_id;
    let previous: i64 = conn
        .query_row(
            "SELECT id FROM gym_periods WHERE guild_id = ?1 AND start_time = ?2",
            params![guild, format_datetime(&at(12, 20, 12, 0))],
            |row| row.get(0),
        )
        .unwrap();
    let result = |user: u64| -> (i64, i64, i64) {
        conn.query_row(
            "SELECT total_count, goal_met, loa_exempt FROM gym_period_results WHERE period_id = ?1 AND user_id = ?2",
            params![previous, user],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
    };
    assert_eq!(result(p1), (1, 0, 1));
    assert_eq!(result(p2), (0, 0, 0));
    assert_eq!(result(p3), (0, 0, 1));
    let week_start = format_datetime(&at(12, 20, 12, 0));
    assert!(
        q::get_active_loa_for_user(&conn, guild, p1, &week_start)
            .unwrap()
            .is_some()
    );
    assert!(
        q::get_active_loa_for_user(&conn, guild, p2, &week_start)
            .unwrap()
            .is_none()
    );
    assert!(
        q::get_active_loa_for_user(&conn, guild, p3, &week_start)
            .unwrap()
            .is_some()
    );
    let status_for = |user: u64| -> String {
        conn.query_row(
            "SELECT status FROM gym_loa_requests WHERE guild_id = ?1 AND user_id = ?2 ORDER BY id DESC LIMIT 1",
            params![guild, user],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(status_for(p1), "approved");
    assert_eq!(status_for(p2), "denied");
    assert_eq!(status_for(p3), "approved");
}

#[test]
fn scenarios_are_deterministic() {
    for scenario in scenarios() {
        let first = (scenario.build)().history().to_vec();
        let second = (scenario.build)().history().to_vec();
        assert_eq!(first, second, "{} is not deterministic", scenario.name);
    }
}

#[test]
fn no_scenario_leaves_a_command_unanswered() {
    for scenario in scenarios() {
        let (_, events) = history(scenario.name);
        assert!(
            !events.iter().any(|e| matches!(e, Event::NoResponse { .. })),
            "{} leaves a command unanswered",
            scenario.name
        );
    }
}

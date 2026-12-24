#![cfg(feature = "sim")]

use chrono::{DateTime, Duration, TimeZone, Utc};
use gym_tracker_bot::core::Post;
use gym_tracker_bot::images::gym::summary::{UserSummary, generate_summary_image};
use gym_tracker_bot::sim::{Driver, Event, Persona, Sim};

fn posts(events: &[Event]) -> Vec<(usize, &Post)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Post { id, post, .. } => Some((*id, post)),
            _ => None,
        })
        .collect()
}

fn only_post(events: &[Event]) -> (usize, &Post) {
    let found = posts(events);
    assert_eq!(found.len(), 1, "{events:?}");
    found[0]
}

fn mentioned(driver: &dyn Driver, content: &str) -> Vec<String> {
    content
        .split("<@")
        .skip(1)
        .filter_map(|rest| rest.split_once('>'))
        .filter_map(|(id, _)| id.parse().ok())
        .filter_map(|id| driver.mention(id))
        .collect()
}

fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, minute, 0)
        .unwrap()
}

fn summary(persona: &Persona, pushes: i32) -> UserSummary {
    let type_counts = if pushes > 0 {
        vec![("push".into(), pushes)]
    } else {
        Vec::new()
    };
    UserSummary {
        name: persona.name().to_string(),
        total: pushes,
        effective_goal: persona.goal(),
        goal_met: false,
        type_counts,
        sub_goals: Vec::new(),
        is_on_loa: false,
    }
}

#[test]
fn unusable_time_offsets_answer_with_usage_and_keep_the_clock() {
    let mut sim = Sim::new(0xA11CE, 4, &[0]);
    let admin = sim.users()[0].clone();
    let start = sim.now();
    let usage = format!(
        "Usage: /time +7d | +3h | +30m | {}",
        start.format("%Y-%m-%dT%H:%M")
    );
    for line in ["/time +3ä", "/time +99999999999d", "/time +100000000d"] {
        let reply = Event::Ephemeral {
            user: admin.clone(),
            text: usage.clone(),
        };
        assert_eq!(sim.run_line(&admin, line), [reply], "{line}");
        assert_eq!(sim.now(), start);
    }
}

#[test]
fn failed_slash_commands_still_show_who_used_them() {
    let mut sim = Sim::new(0xA11CE, 4, &[0]);
    let jess = sim.users()[2].clone();
    let cases = [
        ("/gym season end", "The application did not respond"),
        ("/gym season new", "The application did not respond"),
        ("/gym log", "Missing activity_type."),
        ("/gym log push user2:Nobody", "No user named Nobody."),
        ("/gym dance", "Unknown command /gym dance."),
        ("/dance", "Unknown command: /dance"),
    ];
    for (line, text) in cases {
        let expected = [
            Event::Command {
                user: jess.clone(),
                line: line.to_string(),
            },
            Event::Ephemeral {
                user: jess.clone(),
                text: text.to_string(),
            },
        ];
        assert_eq!(sim.run_line(&jess, line), expected, "{line}");
    }
    let yoga = sim.run_line(&jess, "/gym log yoga");
    assert!(
        matches!(&yoga[1], Event::Ephemeral { text, .. } if text.starts_with("Activity type 'yoga' doesn't exist."))
    );
}

#[test]
fn tagged_log_and_fire_show_up_in_the_rollover() {
    let mut sim = Sim::demo();
    let cast = sim.cast().to_vec();
    let names = sim.users();
    let (admin, marco, jess) = (&names[0], &names[1], &names[2]);

    let logged = sim.run_line(marco, &format!("/gym log push user2:{jess}"));
    let (log_post, post) = only_post(&logged);
    assert_eq!(
        mentioned(&sim, &post.content),
        [marco.clone(), jess.clone()]
    );
    assert_eq!(post.react_with, ["🔥"]);
    let fire = sim.run_line(admin, &format!("/react 🔥 {log_post}"));
    assert!(matches!(fire[..], [Event::Reaction { added: true, .. }]));

    let rollover_at = at(2026, 12, 27, 12, 0);
    let rolled = sim.run_line(admin, "/time 2026-12-27T12:00");
    assert_eq!(rolled.first(), Some(&Event::Clock(rollover_at)));
    assert_eq!(sim.now(), rollover_at);
    let found = posts(&rolled);
    let [(_, weekly), (_, season)] = found[..] else {
        panic!("expected two posts: {rolled:?}")
    };

    let period_start = rollover_at - Duration::days(7);
    assert!(weekly.content.starts_with(&format!(
        "**Weekly Summary — {} to {}**\n",
        period_start.format("%b %-d"),
        rollover_at.format("%b %-d")
    )));
    assert_eq!(mentioned(&sim, &weekly.content), names);
    assert_eq!(
        season.content,
        format!(
            "**Szn 3 Stats — totals through {}**",
            rollover_at.format("%b %-d")
        )
    );

    let mut expected: Vec<UserSummary> = cast
        .iter()
        .enumerate()
        .map(|(i, p)| summary(p, i32::from(i == 1 || i == 2)))
        .collect();
    expected.sort_by_key(|s| std::cmp::Reverse(s.total));
    let expected_png = generate_summary_image(
        "Weekly Summary - Period Complete",
        &format!(
            "{} to {}",
            period_start.format("%Y-%m-%d"),
            rollover_at.format("%Y-%m-%d")
        ),
        &expected,
        &["push".to_string()],
    )
    .unwrap();
    assert_eq!(weekly.files.len(), 1);
    assert_eq!(weekly.files[0].name, "weekly_summary.png");
    assert_eq!(weekly.files[0].bytes, expected_png);
}

#[test]
fn casts_vary_and_scale() {
    assert_eq!(Sim::new(11, 5, &[0]).users(), Sim::new(11, 5, &[0]).users());
    assert_ne!(Sim::new(11, 5, &[0]).users(), Sim::new(12, 5, &[0]).users());
    for count in [1usize, 12] {
        let mut sim = Sim::new(0xA11CE + count as u64, count, &[0]);
        let names = sim.users();
        assert_eq!(names.len(), count);
        let events = sim.run_line(&names[0], "/gym log push image:test.png");
        assert!(posts(&events).iter().any(|(_, p)| p.files.len() == 1));
        let events = sim.run_line(&names[0], "/time +7d");
        assert!(
            posts(&events)
                .iter()
                .any(|(_, p)| p.content.contains("Weekly Summary"))
        );
    }
}

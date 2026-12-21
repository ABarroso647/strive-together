use chrono::{Duration, Timelike};
use gym_tracker_bot::core::Post;
use gym_tracker_bot::images::gym::summary::{UserSummary, generate_summary_image};
use gym_tracker_bot::sim::seed::demo_season;
use gym_tracker_bot::sim::{Driver, Event, Sim};

fn posts(events: &[Event]) -> Vec<(usize, &Post)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Post { id, post, .. } => Some((*id, post)),
            _ => None,
        })
        .collect()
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

fn names() -> Vec<String> {
    demo_season().names()
}

fn summary(name: &str, goal: i32, pushes: i32) -> UserSummary {
    UserSummary {
        name: name.to_string(),
        total: pushes,
        effective_goal: goal,
        goal_met: false,
        type_counts: if pushes > 0 {
            vec![("push".to_string(), pushes)]
        } else {
            Vec::new()
        },
        sub_goals: Vec::new(),
        is_on_loa: false,
    }
}

#[test]
fn unusable_time_offsets_answer_with_usage_and_keep_the_clock() {
    let names = names();
    let admin = names[0].clone();
    let mut sim = Sim::new(demo_season(), &[&admin]);
    let start = sim.now();
    let usage = format!(
        "Usage: /time +7d | +3h | +30m | {}",
        start.format("%Y-%m-%dT%H:%M")
    );

    for line in ["/time +3ä", "/time +99999999999d", "/time +100000000d"] {
        assert_eq!(
            sim.run_line(&admin, line),
            [Event::Ephemeral {
                user: admin.clone(),
                text: usage.clone(),
            }],
            "{}",
            line
        );
        assert_eq!(sim.now(), start);
    }
}

#[test]
fn failed_slash_commands_still_show_who_used_them() {
    let names = names();
    let admin = names[0].clone();
    let jess = names[2].clone();
    let mut sim = Sim::new(demo_season(), &[&admin]);

    for (line, error) in [
        ("/gym season end", "The application did not respond"),
        ("/gym season new", "The application did not respond"),
        ("/gym log", "Missing activity_type."),
        ("/gym log push user2:Nobody", "No user named Nobody."),
        (
            "/gym log yoga",
            "Activity type 'yoga' doesn't exist.\nAvailable types: bike, hiit, legs, lower, machine_cardio, pull, push, run, upper",
        ),
        ("/gym dance", "Unknown command /gym dance."),
        ("/dance", "Unknown command: /dance"),
    ] {
        assert_eq!(
            sim.run_line(&jess, line),
            [
                Event::Command {
                    user: jess.clone(),
                    line: line.to_string(),
                },
                Event::Ephemeral {
                    user: jess.clone(),
                    text: error.to_string(),
                },
            ],
            "{}",
            line
        );
    }
}

#[test]
fn tagged_log_and_fire_show_up_in_the_rollover() {
    let names = names();
    let admin = names[0].clone();
    let marco = names[1].clone();
    let jess = names[2].clone();
    let mut sim = Sim::new(demo_season(), &[&admin]);

    let logged = sim.run_line(&marco, &format!("/gym log push user2:{}", jess));
    let [(log_post, post)] = posts(&logged)[..] else {
        panic!("expected one log post, got {:?}", logged);
    };
    assert_eq!(mentioned(&sim, &post.content), [marco.clone(), jess]);
    assert_eq!(post.react_with, ["🔥"]);

    let fire = sim.run_line(&admin, &format!("/react 🔥 {}", log_post));
    assert_eq!(
        fire,
        [Event::Reaction {
            user: admin.clone(),
            emoji: "🔥".to_string(),
            post_id: log_post,
            added: true,
        }]
    );

    let rollover_at = (sim.now() + Duration::days(7))
        .with_minute(0)
        .unwrap()
        .with_second(0)
        .unwrap()
        .with_nanosecond(0)
        .unwrap();
    let rolled = sim.run_line(
        &admin,
        &format!("/time {}", rollover_at.format("%Y-%m-%dT%H:%M")),
    );
    assert_eq!(rolled.first(), Some(&Event::Clock(rollover_at)));
    assert_eq!(sim.now(), rollover_at);

    let rollover_posts = posts(&rolled);
    let [(_, weekly), (_, season)] = rollover_posts[..] else {
        panic!("expected summary and season posts, got {:?}", rolled);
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

    let expected = generate_summary_image(
        "Weekly Summary - Period Complete",
        &format!(
            "{} to {}",
            period_start.format("%Y-%m-%d"),
            rollover_at.format("%Y-%m-%d")
        ),
        &[
            summary(&names[1], 4, 1),
            summary(&names[2], 3, 1),
            summary(&names[0], 4, 0),
            summary(&names[3], 4, 0),
            summary(&names[4], 4, 0),
            summary(&names[5], 3, 0),
            summary(&names[6], 4, 0),
        ],
        &["push".to_string()],
    )
    .unwrap();
    assert_eq!(weekly.files.len(), 1);
    assert_eq!(weekly.files[0].name, "weekly_summary.png");
    assert!(weekly.files[0].bytes == expected);
}

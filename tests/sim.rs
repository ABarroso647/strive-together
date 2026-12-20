use chrono::{TimeZone, Utc};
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
    let mut sim = Sim::new(demo_season(), &["Adam"]);
    let start = sim.now();

    for line in ["/time +3ä", "/time +99999999999d", "/time +100000000d"] {
        assert_eq!(
            sim.run_line("Adam", line),
            [Event::Ephemeral {
                user: "Adam".to_string(),
                text: "Usage: /time +7d | +3h | +30m | 2026-12-20T12:00".to_string(),
            }],
            "{}",
            line
        );
        assert_eq!(sim.now(), start);
    }
}

#[test]
fn failed_slash_commands_still_show_who_used_them() {
    let mut sim = Sim::new(demo_season(), &["Adam"]);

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
            sim.run_line("Jess", line),
            [
                Event::Command {
                    user: "Jess".to_string(),
                    line: line.to_string(),
                },
                Event::Ephemeral {
                    user: "Jess".to_string(),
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
    let mut sim = Sim::new(demo_season(), &["Adam"]);

    let logged = sim.run_line("Marco", "/gym log push user2:Jess");
    let [(log_post, post)] = posts(&logged)[..] else {
        panic!("expected one log post, got {:?}", logged);
    };
    assert_eq!(mentioned(&sim, &post.content), ["Marco", "Jess"]);
    assert_eq!(post.react_with, ["🔥"]);

    let fire = sim.run_line("Adam", &format!("/react 🔥 {}", log_post));
    assert_eq!(
        fire,
        [Event::Reaction {
            user: "Adam".to_string(),
            emoji: "🔥".to_string(),
            post_id: log_post,
            added: true,
        }]
    );

    let rolled = sim.run_line("Adam", "/time 2026-12-27T12:00");
    let rollover_at = Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap();
    assert_eq!(rolled.first(), Some(&Event::Clock(rollover_at)));
    assert_eq!(sim.now(), rollover_at);

    let rollover_posts = posts(&rolled);
    let [(_, weekly), (_, season)] = rollover_posts[..] else {
        panic!("expected summary and season posts, got {:?}", rolled);
    };
    assert!(
        weekly
            .content
            .starts_with("**Weekly Summary — Dec 20 to Dec 27**\n")
    );
    assert_eq!(
        mentioned(&sim, &weekly.content),
        ["Adam", "Marco", "Jess", "Priya", "Tyler", "Dani", "Chris"]
    );
    assert_eq!(season.content, "**Szn 3 Stats — totals through Dec 27**");

    let expected = generate_summary_image(
        "Weekly Summary - Period Complete",
        "2026-12-20 to 2026-12-27",
        &[
            summary("Marco", 4, 1),
            summary("Jess", 3, 1),
            summary("Adam", 4, 0),
            summary("Priya", 4, 0),
            summary("Tyler", 4, 0),
            summary("Dani", 3, 0),
            summary("Chris", 4, 0),
        ],
        &["push".to_string()],
    )
    .unwrap();
    assert_eq!(weekly.files.len(), 1);
    assert_eq!(weekly.files[0].name, "weekly_summary.png");
    assert!(weekly.files[0].bytes == expected);
}

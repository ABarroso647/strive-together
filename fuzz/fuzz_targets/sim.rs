#![no_main]

use arbitrary::Arbitrary;
use gym_tracker_bot::sim::testing::mention_ids;
use gym_tracker_bot::sim::{Driver, Event, Sim};
use libfuzzer_sys::fuzz_target;

const LINES: [&str; 19] = [
    "/gym log push",
    "/gym log push image:bench",
    "/gym log legs user2:{USER}",
    "/gym log_past pull 2",
    "/gym season end",
    "/gym season new",
    "/gym season list",
    "/time +1d",
    "/time +3h",
    "/time +30m",
    "/time +3ä",
    "/time +99999999999d",
    "/time +100000000d",
    "/time +7d",
    "/react 🔥 1",
    "/unreact 🔥 1",
    "/react 🤔 1",
    "/gym log yoga",
    "/gym season bogus 7",
];

#[derive(Arbitrary, Debug)]
struct Input {
    seed: u64,
    people: u8,
    admins: u8,
    steps: Vec<Action>,
}

#[derive(Arbitrary, Debug)]
struct Action {
    actor: u8,
    template: u8,
    post: u8,
    raw_gym: Option<String>,
}

fn count(conn: &rusqlite::Connection, sql: &str, args: impl rusqlite::Params) -> i64 {
    conn.query_row(sql, args, |row| row.get(0)).unwrap()
}

fn check(sim: &Sim, events: &[Event]) {
    let conn = sim.seeded().db.conn();
    let guild = sim.seeded().guild_id;
    let users: Vec<u64> = conn
        .prepare("SELECT user_id FROM gym_users WHERE guild_id=?1 ORDER BY user_id")
        .unwrap()
        .query_map([guild], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(users.len(), sim.cast().len());

    for prefix in ["gym_periods", "gym_seasons"] {
        let current = count(
            &conn,
            &format!("SELECT COUNT(*) FROM {prefix} WHERE guild_id=?1 AND is_current=1"),
            [guild],
        );
        assert!(current <= 1);
    }
    for &uid in &users {
        let goal = count(
            &conn,
            "SELECT total_goal FROM gym_user_goal_config WHERE guild_id=?1 AND user_id=?2",
            rusqlite::params![guild, uid],
        );
        let archived = count(
            &conn,
            "SELECT COALESCE(SUM(total_count),0) FROM gym_period_results pr JOIN gym_periods p ON p.id=pr.period_id WHERE p.guild_id=?1 AND pr.user_id=?2",
            rusqlite::params![guild, uid],
        );
        let total = count(
            &conn,
            "SELECT COALESCE(SUM(total_count),0) FROM gym_user_totals WHERE guild_id=?1 AND user_id=?2",
            rusqlite::params![guild, uid],
        );
        assert!(goal > 0);
        assert_eq!(total, archived);
    }

    let periods: Vec<i64> = conn
        .prepare("SELECT id FROM gym_periods WHERE guild_id=?1")
        .unwrap()
        .query_map([guild], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for period in periods {
        let logs = count(&conn, "SELECT COUNT(*) FROM gym_logs WHERE period_id=?1", [period]);
        let counted: i64 = users
            .iter()
            .map(|&uid| {
                count(
                    &conn,
                    "SELECT COUNT(*) FROM gym_logs WHERE period_id=?1 AND user_id=?2",
                    rusqlite::params![period, uid],
                )
            })
            .sum();
        assert_eq!(logs, counted);
        let current = count(&conn, "SELECT is_current FROM gym_periods WHERE id=?1", [period]);
        if current == 1 {
            assert_eq!(
                count(&conn, "SELECT COUNT(*) FROM gym_period_results WHERE period_id=?1", [period]),
                0
            );
        } else {
            let results = count(
                &conn,
                "SELECT COUNT(*) FROM gym_period_results WHERE period_id=?1",
                [period],
            );
            assert_eq!(results, users.len() as i64);
            for &uid in &users {
                let archived = count(
                    &conn,
                    "SELECT total_count FROM gym_period_results WHERE period_id=?1 AND user_id=?2",
                    rusqlite::params![period, uid],
                );
                let actual = count(
                    &conn,
                    "SELECT COUNT(*) FROM gym_logs WHERE period_id=?1 AND user_id=?2",
                    rusqlite::params![period, uid],
                );
                assert_eq!(archived, actual);
            }
        }
    }

    let mut post_id = 0usize;
    let mut clock = None;
    for event in events {
        match event {
            Event::Post { id, post, .. } => {
                post_id += 1;
                assert_eq!(*id, post_id);
                assert!(!post.content.is_empty());
                for id in mention_ids(&post.content) {
                    assert!(sim.mention(id).is_some(), "unresolved mention {id}");
                }
                for file in &post.files {
                    assert!(!file.name.is_empty());
                    assert!(file.bytes.starts_with(&[0x89, b'P', b'N', b'G']));
                }
                assert!(post.react_with.iter().all(|emoji| emoji == "🔥"));
            }
            Event::Clock(at) => {
                assert!(clock.is_none_or(|prev| prev <= *at));
                assert!(at <= &sim.now());
                clock = Some(*at);
            }
            Event::Ephemeral { user, text } => assert!(!user.is_empty() && !text.is_empty()),
            Event::Command { user, line } => assert!(!user.is_empty() && !line.is_empty()),
            Event::Reaction { user, emoji, .. } => assert!(!user.is_empty() && emoji == "🔥"),
        }
    }
}

fuzz_target!(|input: Input| {
    let people = 1 + usize::from(input.people % 12);
    let admin = usize::from(input.admins) % people;
    let mut sim = Sim::new(input.seed, people, &[admin]);
    let names = sim.users();

    for action in input.steps.into_iter().take(24) {
        let actor = names[usize::from(action.actor) % names.len()].clone();
        let line = match action.raw_gym {
            Some(raw) => format!("/gym {}", raw.chars().take(40).collect::<String>()),
            None => {
                let mut line = LINES[usize::from(action.template) % LINES.len()].to_string();
                let other = names[(usize::from(action.actor) + 1) % names.len()].clone();
                line = line.replace("{USER}", &other);
                if line.starts_with("/react") || line.starts_with("/unreact") {
                    let post = 1 + usize::from(action.post) % (sim.history().len() + 2);
                    line = line.replace(" 1", &format!(" {post}"));
                }
                line
            }
        };
        let before = sim.history().len();
        let new = sim.run_line(&actor, &line);
        assert_eq!(sim.history()[before..], new[..]);
        let maybe_noop = line.starts_with("/react") || line.starts_with("/unreact");
        assert!(
            maybe_noop || !new.is_empty(),
            "no events for {line:?}"
        );
        check(&sim, sim.history());
    }
    check(&sim, sim.history());
});

#![cfg(feature = "sim")]

use std::collections::HashMap;

use chrono::{Duration, TimeZone, Utc};
use gym_tracker_bot::core::log::{WeeksAgo, log as core_log};
use gym_tracker_bot::db::gym::models::LoaStatus;
use gym_tracker_bot::db::gym::queries;
use gym_tracker_bot::images::gym::summary::{UserSummary, generate_summary_image};
use gym_tracker_bot::sim::testing::{at, mentioned, only_post, posts};
use gym_tracker_bot::sim::{Driver, Event, Persona, Sim};
use gym_tracker_bot::util::time::format_datetime;
use rusqlite::params;

fn count(conn: &rusqlite::Connection, sql: &str, args: impl rusqlite::Params) -> i64 {
    conn.query_row(sql, args, |row| row.get(0)).unwrap()
}

fn totals(conn: &rusqlite::Connection, guild_id: u64, user_id: u64) -> (i32, i32, i32) {
    conn.query_row(
        "SELECT total_count, achieved_goals, missed_goals FROM gym_user_totals WHERE guild_id = ?1 AND user_id = ?2",
        params![guild_id, user_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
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
        (
            "/gym log_past pull 0",
            "weeks_ago must be a number from 1 to 12.",
        ),
        (
            "/gym log_past pull -1",
            "weeks_ago must be a number from 1 to 12.",
        ),
        (
            "/gym log_past pull 13",
            "weeks_ago must be a number from 1 to 12.",
        ),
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
    assert!(WeeksAgo::new(0).is_err());
    assert!(WeeksAgo::new(-1).is_err());
    assert!(WeeksAgo::new(13).is_err());
    assert!(WeeksAgo::new(1).is_ok() && WeeksAgo::new(12).is_ok());
}

#[test]
fn tagged_log_fire_reactions_and_rollover_reach_the_database() {
    let mut sim = Sim::demo();
    let cast = sim.cast().to_vec();
    let names = sim.users();
    let (admin, marco, jess) = (&cast[0], &cast[1], &cast[2]);
    let (admin_name, marco_name, jess_name) = (&names[0], &names[1], &names[2]);
    assert_eq!(marco.name(), marco_name);
    assert_eq!(jess.name(), jess_name);

    let logged = sim.run_line(marco_name, &format!("/gym log push user2:{jess_name}"));
    let (log_post, post) = only_post(&logged);
    assert_eq!(
        mentioned(&sim, &post.content),
        [marco_name.clone(), jess_name.clone()]
    );
    assert_eq!(post.react_with, ["🔥"]);

    let guild = sim.seeded().guild_id;
    let now = sim.now();
    let (message_id, linked_message) = {
        let conn = sim.seeded().db.conn();
        let message_id: u64 = conn
            .query_row(
                "SELECT message_id FROM gym_log_messages WHERE guild_id = ?1 ORDER BY rowid DESC LIMIT 1",
                [guild],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            queries::get_log_message_guild(&conn, message_id).unwrap(),
            Some(guild)
        );
        let linked: Option<u64> = conn
            .query_row(
                "SELECT message_id FROM gym_logs WHERE guild_id = ?1 AND user_id = ?2 AND logged_at = ?3",
                params![guild, marco.user_id(), format_datetime(&now)],
                |row| row.get(0),
            )
            .unwrap();
        (message_id, linked)
    };
    assert_eq!(linked_message, Some(message_id));

    let fire = sim.run_line(admin_name, &format!("/react 🔥 {log_post}"));
    assert!(matches!(fire[..], [Event::Reaction { added: true, .. }]));
    {
        let conn = sim.seeded().db.conn();
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM gym_log_reactions WHERE message_id = ?1 AND reactor_user_id = ?2",
                params![message_id, admin.user_id()]
            ),
            1
        );
    }
    let un = sim.run_line(admin_name, &format!("/unreact 🔥 {log_post}"));
    assert!(matches!(un[..], [Event::Reaction { added: false, .. }]));
    {
        let conn = sim.seeded().db.conn();
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM gym_log_reactions WHERE message_id = ?1 AND reactor_user_id = ?2",
                params![message_id, admin.user_id()]
            ),
            0
        );
    }
    sim.run_line(admin_name, &format!("/react 🔥 {log_post}"));
    sim.run_line(jess_name, &format!("/react 😂 {log_post}"));
    {
        let conn = sim.seeded().db.conn();
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM gym_log_reactions WHERE message_id = ?1 AND reactor_user_id = ?2",
                params![message_id, admin.user_id()]
            ),
            1
        );
        assert_eq!(
            count(
                &conn,
                "SELECT COUNT(*) FROM gym_log_reactions WHERE message_id = ?1 AND reactor_user_id = ?2",
                params![message_id, jess.user_id()]
            ),
            0
        );
        assert_eq!(
            queries::get_log_message_guild(&conn, message_id).unwrap(),
            Some(guild)
        );
    }

    let old_period = {
        let conn = sim.seeded().db.conn();
        queries::get_current_period(&conn, guild).unwrap().unwrap()
    };
    let season = {
        let conn = sim.seeded().db.conn();
        queries::get_current_season(&conn, guild).unwrap().unwrap()
    };

    let rollover_at = at(12, 27, 12, 0);
    let rolled = sim.run_line(admin_name, "/time 2026-12-27T12:00");
    assert_eq!(rolled.first(), Some(&Event::Clock(rollover_at)));
    assert_eq!(sim.now(), rollover_at);
    let found = posts(&rolled);
    let [(_, weekly), (_, season_post)] = found[..] else {
        panic!("expected two posts: {rolled:?}");
    };
    let period_start = rollover_at - Duration::days(7);
    assert!(weekly.content.starts_with(&format!(
        "**Weekly Summary — {} to {}**\n",
        period_start.format("%b %-d"),
        rollover_at.format("%b %-d")
    )));
    assert_eq!(mentioned(&sim, &weekly.content), names);
    assert_eq!(
        season_post.content,
        format!(
            "**Szn 3 Stats — totals through {}**",
            rollover_at.format("%b %-d")
        )
    );

    let expected_start = at(12, 27, 12, 0);
    let expected_end = Utc.with_ymd_and_hms(2027, 1, 3, 12, 0, 0).unwrap();
    {
        let conn = sim.seeded().db.conn();
        let current = queries::get_current_period(&conn, guild).unwrap().unwrap();
        assert_ne!(current.id, old_period.id);
        assert_eq!(current.start_time, format_datetime(&expected_start));
        assert_eq!(current.end_time, format_datetime(&expected_end));
        let season_id: Option<i64> = conn
            .query_row(
                "SELECT season_id FROM gym_periods WHERE id = ?1",
                [current.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(season_id, Some(season.id));

        let results: HashMap<u64, (i32, bool, bool)> =
            queries::get_period_results(&conn, old_period.id)
                .unwrap()
                .into_iter()
                .map(|(uid, total, met, exempt)| (uid, (total, met, exempt)))
                .collect();
        assert_eq!(results.get(&marco.user_id()), Some(&(1, false, false)));
        assert_eq!(results.get(&jess.user_id()), Some(&(1, false, false)));
        let push_counts: i64 = conn
            .query_row(
                "SELECT count FROM gym_period_type_counts WHERE period_id = ?1 AND user_id = ?2 AND activity_type = 'push'",
                params![old_period.id, marco.user_id()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(push_counts, 1);
    }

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
fn log_past_lands_two_weeks_back() {
    let mut sim = Sim::new(0xA11CE, 4, &[0]);
    let cast = sim.cast().to_vec();
    let user = &cast[1];
    let reply_id = sim.log_past(user, "pull", 2).expect("log_past should post");
    let conn = sim.seeded().db.conn();
    let guild = sim.seeded().guild_id;
    let periods = queries::get_completed_periods(&conn, guild, 2).unwrap();
    assert_eq!(periods.len(), 2);
    let expected = &periods[0];
    assert_ne!(expected.id, periods[1].id);
    let target: Option<i64> = conn
        .query_row(
            "SELECT period_id FROM gym_logs WHERE guild_id = ?1 AND user_id = ?2 AND logged_at = ?3 AND activity_type = 'pull' ORDER BY id DESC LIMIT 1",
            params![guild, user.user_id(), format_datetime(&sim.now())],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(target, Some(expected.id));
    let reply = sim
        .history()
        .iter()
        .find_map(|event| match event {
            Event::Post { id, post, .. } if *id == reply_id => Some(post),
            _ => None,
        })
        .unwrap();
    assert!(reply.content.contains(&format!(
        "week of {} to {}.",
        &expected.start_time[..10],
        &expected.end_time[..10]
    )));
    assert!(reply.content.contains(&format!("<@{}>", user.user_id())));
}

#[test]
fn rollover_archives_types_loa_totals_and_skipped_note() {
    let mut sim = Sim::new(0xBEEF, 4, &[0]);
    let cast = sim.cast().to_vec();
    let admin = &cast[0];
    let normal = &cast[1];
    let loa_user = &cast[2];
    let miss_user = &cast[3];
    let guild = sim.seeded().guild_id;

    let old_period = {
        let conn = sim.seeded().db.conn();
        let period = queries::get_current_period(&conn, guild).unwrap().unwrap();
        let request = queries::insert_loa_request(
            &conn,
            guild,
            loa_user.user_id(),
            &format_datetime(&(sim.now() - Duration::days(2))),
            1,
            sim.seeded().channel_id,
            &format_datetime(&(sim.now() - Duration::days(1))),
            &period.start_time,
            &period.end_time,
        )
        .unwrap();
        queries::resolve_loa(&conn, request, LoaStatus::Approved).unwrap();
        period
    };
    let (normal_before, loa_before, miss_before) = {
        let conn = sim.seeded().db.conn();
        (
            totals(&conn, guild, normal.user_id()),
            totals(&conn, guild, loa_user.user_id()),
            totals(&conn, guild, miss_user.user_id()),
        )
    };
    let normal_goal = normal.goal();
    for _ in 0..normal_goal {
        sim.log(normal, "push", None).expect("push should post");
    }
    sim.log(normal, "pull", None).expect("pull should post");
    let loa_goal = loa_user.goal();
    for _ in 0..=loa_goal {
        sim.log(loa_user, "push", None)
            .expect("LOA push should post");
    }
    sim.time(admin, "+7d");

    let conn = sim.seeded().db.conn();
    let results: HashMap<u64, (i32, bool, bool)> =
        queries::get_period_results(&conn, old_period.id)
            .unwrap()
            .into_iter()
            .map(|(uid, total, met, exempt)| (uid, (total, met, exempt)))
            .collect();
    assert_eq!(
        results.get(&normal.user_id()),
        Some(&(normal_goal + 1, true, false))
    );
    assert_eq!(
        results.get(&loa_user.user_id()),
        Some(&(loa_goal + 1, false, true))
    );
    assert_eq!(results.get(&miss_user.user_id()), Some(&(0, false, false)));

    let type_counts: Vec<(String, i32)> = conn
        .prepare("SELECT activity_type, count FROM gym_period_type_counts WHERE period_id = ?1 AND user_id = ?2 ORDER BY activity_type")
        .unwrap()
        .query_map(params![old_period.id, normal.user_id()], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        type_counts,
        [("pull".to_string(), 1), ("push".to_string(), normal_goal)]
    );

    let normal_after = totals(&conn, guild, normal.user_id());
    let loa_after = totals(&conn, guild, loa_user.user_id());
    let miss_after = totals(&conn, guild, miss_user.user_id());
    assert_eq!(
        (
            normal_after.0 - normal_before.0,
            normal_after.1 - normal_before.1,
            normal_after.2 - normal_before.2,
        ),
        (normal_goal + 1, 1, 0)
    );
    assert_eq!(
        (
            loa_after.0 - loa_before.0,
            loa_after.1 - loa_before.1,
            loa_after.2 - loa_before.2,
        ),
        (loa_goal + 1, 0, 0)
    );
    assert_eq!(
        (
            miss_after.0 - miss_before.0,
            miss_after.1 - miss_before.1,
            miss_after.2 - miss_before.2,
        ),
        (0, 0, 1)
    );

    let invalid = 999_999u64;
    let skipped = core_log(
        &conn,
        guild,
        miss_user.user_id(),
        &[invalid],
        "push",
        None,
        sim.now(),
    )
    .unwrap();
    assert!(
        skipped
            .post
            .content
            .contains(&format!("Skipped <@{invalid}> — not in tracker"))
    );
    assert_eq!(
        count(
            &conn,
            "SELECT COUNT(*) FROM gym_logs WHERE user_id = ?1",
            [invalid]
        ),
        0
    );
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

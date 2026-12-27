#![cfg(feature = "sim")]

use chrono::{Duration, TimeZone, Utc};
use gym_tracker_bot::core::dispute::vote_posted;
use gym_tracker_bot::core::loa::{CANCEL, CONFIRM, CONFIRM_EXTRA, TIMED_OUT};
use gym_tracker_bot::core::respond::{Visibility, message_link};
use gym_tracker_bot::core::vote::VOTE_EMOJIS;
use gym_tracker_bot::db::gym::models::{MessageRef, VoteKind};
use gym_tracker_bot::db::gym::queries;
use gym_tracker_bot::images::gym::summary::{UserSummary, generate_summary_image};
use gym_tracker_bot::sim::testing::{at, mentioned, only_post, posts};
use gym_tracker_bot::sim::{Driver, Event, Sim, no_button};
use gym_tracker_bot::util::time::format_datetime;

#[test]
fn invalid_inputs_emit_expected_events_and_keep_the_clock() {
    let mut sim = Sim::new(0xA11CE, 4, &[0]);
    let jess = sim.users()[2].clone();
    let start = sim.now();
    let usage = format!(
        "Usage: /time +7d | +3h | +30m | {}",
        start.format("%Y-%m-%dT%H:%M")
    );
    let reply = |text: &str| Event::Ephemeral {
        user: jess.clone(),
        text: text.to_string(),
    };
    let unanswered = Event::NoResponse { user: jess.clone() };
    let weeks_ago = reply("weeks_ago must be a number from 1 to 12.");
    let cases = [
        ("/time +3ä", reply(&usage), false),
        ("/time +99999999999d", reply(&usage), false),
        ("/time +100000000d", reply(&usage), false),
        (
            "/gym season end include_current_week:true",
            unanswered.clone(),
            true,
        ),
        (
            "/gym season new include_current_week:false",
            unanswered,
            true,
        ),
        ("/gym log", reply("Missing activity_type."), true),
        (
            "/gym log push user2:Nobody",
            reply("No user named Nobody."),
            true,
        ),
        ("/gym log_past pull 0", weeks_ago.clone(), true),
        ("/gym log_past pull -1", weeks_ago.clone(), true),
        ("/gym log_past pull 13", weeks_ago, true),
        (
            "/gym log yoga",
            reply(
                "Activity type 'yoga' doesn't exist.\nAvailable types: bike, hiit, legs, lower, machine_cardio, pull, push, run, upper",
            ),
            true,
        ),
        ("/gym dance", reply("Unknown command /gym dance."), true),
        ("/dance", reply("Unknown command: /dance"), true),
    ];
    for (line, answer, command) in cases {
        let expected = if command {
            vec![
                Event::Command {
                    user: jess.clone(),
                    line: line.to_string(),
                    deferred: None,
                },
                answer,
            ]
        } else {
            vec![answer]
        };
        assert_eq!(sim.run_line(&jess, line), expected, "{line}");
        assert_eq!(sim.now(), start);
    }
}

#[test]
fn tagged_log_and_rollover_reach_the_database() {
    let mut sim = Sim::demo();
    let cast = sim.cast().to_vec();
    let names = sim.users();
    let logged = sim.run_line(&names[1], &format!("/gym log push user2:{}", names[2]));
    let found = posts(&logged);
    let (_, post) = found[0];
    assert_eq!(
        mentioned(&sim, &post.content),
        vec![names[1].clone(), names[2].clone()]
    );
    assert_eq!(post.react_with, ["🔥"]);
    let guild = sim.seeded().guild_id;
    let season = {
        let conn = sim.seeded().db.conn();
        queries::get_current_season(&conn, guild).unwrap().unwrap()
    };
    let rollover_at = at(12, 27, 12, 0);
    let rolled = sim.run_line(&names[0], "/time 2026-12-27T12:00");
    assert_eq!(rolled.first(), Some(&Event::Clock(rollover_at)));
    assert_eq!(sim.now(), rollover_at);
    let found = posts(&rolled);
    assert_eq!(found.len(), 2);
    let weekly = found[0].1;
    let season_post = found[1].1;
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
    assert_eq!(season_post.files[0].name, "season_stats.png");

    let conn = sim.seeded().db.conn();
    let current = queries::get_current_period(&conn, guild).unwrap().unwrap();
    assert_eq!(current.start_time, format_datetime(&at(12, 27, 12, 0)));
    assert_eq!(
        current.end_time,
        format_datetime(&Utc.with_ymd_and_hms(2027, 1, 3, 12, 0, 0).unwrap())
    );
    let season_id: Option<i64> = conn
        .query_row(
            "SELECT season_id FROM gym_periods WHERE id = ?1",
            [current.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(season_id, Some(season.id));
    drop(conn);

    let mut expected: Vec<UserSummary> = cast
        .iter()
        .enumerate()
        .map(|(i, p)| UserSummary {
            name: p.name().into(),
            total: i32::from(i == 1 || i == 2),
            effective_goal: p.goal(),
            goal_met: false,
            type_counts: if i == 1 || i == 2 {
                vec![("push".into(), 1)]
            } else {
                Vec::new()
            },
            sub_goals: Vec::new(),
            is_on_loa: false,
        })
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
    assert_eq!(weekly.files[0].name, "weekly_summary.png");
    assert_eq!(weekly.files[0].bytes, expected_png);
}

#[test]
fn dispute_reply_is_ephemeral_and_the_vote_is_a_plain_channel_post() {
    let mut sim = Sim::demo();
    let names = sim.users();
    let (logged, _) = only_post(&sim.run_line(&names[1], "/gym log push"));
    let line = format!("/gym dispute {logged}");
    let events = sim.run_line(&names[2], &line);
    let (vote_id, vote) = only_post(&events);
    assert_eq!(vote.react_with, VOTE_EMOJIS);
    let vote_message: u64 = sim
        .seeded()
        .db
        .conn()
        .query_row("SELECT vote_message_id FROM gym_log_disputes", [], |r| {
            r.get(0)
        })
        .unwrap();
    let [
        Event::Command {
            user,
            line: shown,
            deferred,
        },
        Event::Ephemeral { user: to, text },
        Event::Post { id, .. },
    ] = events.as_slice()
    else {
        panic!("{events:?}");
    };
    assert_eq!(
        (user, shown, *deferred, to, *id),
        (
            &names[2],
            &line,
            Some(Visibility::Ephemeral),
            &names[2],
            vote_id
        )
    );
    let vote = MessageRef {
        channel_id: sim.seeded().channel_id,
        message_id: vote_message,
    };
    assert_eq!(
        *text,
        vote_posted(&message_link(sim.seeded().guild_id, vote))
    );
}

#[test]
fn loa_votes_post_only_after_the_requester_clicks() {
    let mut sim = Sim::demo();
    let names = sim.users();
    let (guild, cast) = (sim.seeded().guild_id, sim.cast().to_vec());
    let rollover = &[CONFIRM_EXTRA, CONFIRM, CANCEL][..];
    let rows = [
        (1, "", &[CONFIRM, CANCEL][..], CONFIRM, Some(1)),
        (2, "", &[CONFIRM, CANCEL], CANCEL, None),
        (3, " 2026-12-27", rollover, CONFIRM_EXTRA, Some(2)),
        (4, " 2026-12-27", rollover, CONFIRM, Some(1)),
    ];
    for (who, start, button_ids, click, weeks) in rows {
        let (user, other) = (&names[who], &names[who + 1]);
        let line = format!("/gym loa request 1{start}");
        let asked = sim.run_line(user, &line);
        let [
            Event::Command {
                user: by,
                line: shown,
                deferred: None,
            },
            Event::Prompt {
                id,
                user: to,
                buttons,
                ..
            },
        ] = asked.as_slice()
        else {
            panic!("{line}: {asked:?}");
        };
        assert_eq!((by, shown, to), (user, &line, user));
        let shown: Vec<_> = buttons.iter().map(|b| b.id).collect();
        assert_eq!(shown, button_ids);
        let label = &buttons.iter().find(|b| b.id == click).unwrap().label;
        let press = format!("/click {label}");
        let refused = Event::Ephemeral {
            user: other.clone(),
            text: no_button(label),
        };
        assert_eq!(sim.run_line(other, &press), [refused]);
        let clicked = sim.run_line(user, &press);
        let click_event = Event::Click {
            user: user.clone(),
            prompt: *id,
            label: label.clone(),
        };
        assert_eq!(clicked[0], click_event);
        let votes = posts(&clicked[1..]);
        assert_eq!(clicked.len(), 1 + votes.len(), "{clicked:?}");
        let pending = {
            let conn = sim.seeded().db.conn();
            queries::get_pending_loa_for_user(&conn, guild, cast[who].user_id()).unwrap()
        };
        match weeks {
            Some(weeks) => {
                let [(_, vote)] = votes.as_slice() else {
                    panic!("{clicked:?}");
                };
                assert_eq!(vote.react_with, VOTE_EMOJIS);
                let kind = pending.map(|p| p.kind);
                assert!(
                    matches!(kind, Some(VoteKind::Loa { weeks: w, .. }) if w == weeks),
                    "{kind:?}"
                );
            }
            None => assert!(votes.is_empty() && pending.is_none()),
        }
    }
}

#[test]
fn unanswered_loa_prompt_times_out() {
    let mut sim = Sim::demo();
    let user = sim.users()[1].clone();
    let asked = sim.run_line(&user, "/gym loa request 1");
    let Event::Prompt { id, buttons, .. } = &asked[1] else {
        panic!("{asked:?}");
    };
    let timed_out = Event::Prompt {
        id: *id,
        user: user.clone(),
        text: TIMED_OUT.into(),
        buttons: Vec::new(),
    };
    assert!(sim.run_line(&user, "/time +1m").contains(&timed_out));
    let label = &buttons[0].label;
    let refused = Event::Ephemeral {
        user: user.clone(),
        text: no_button(label),
    };
    assert_eq!(sim.run_line(&user, &format!("/click {label}")), [refused]);
}

#[test]
fn casts_vary_and_scale() {
    assert_ne!(Sim::new(1, 5, &[0]).users(), Sim::new(2, 5, &[0]).users());
    for count in [1usize, 12] {
        let mut sim = Sim::new(count as u64, count, &[0]);
        assert_eq!(sim.users().len(), count);
        let events = sim.run_line(&sim.users()[0], "/gym log push image:test.png");
        assert!(posts(&events).iter().any(|(_, p)| p.files.len() == 1));
        assert!(
            posts(&sim.run_line(&sim.users()[0], "/time +7d"))
                .iter()
                .any(|(_, p)| p.content.contains("Weekly Summary"))
        );
    }
}

use chrono::{Duration, TimeZone, Utc};
#[cfg(feature = "sim")]
use resvg::tiny_skia::Pixmap;

use super::images;
use super::posts::lead_in_posts;
use super::stats::{GoalOutcome, WeekResult};
use super::*;
use crate::core::{People, Person};
use crate::db::Database;
use crate::db::gym::queries;
use crate::db::testing::{self, CHANNEL, GUILD};
#[cfg(feature = "sim")]
use crate::sim::seed::demo_season;
use crate::util::rng::Mulberry32;
use crate::util::time::format_datetime;

struct Small {
    db: Database,
    season_id: i64,
    periods: Vec<i64>,
    people: People,
}

fn small_season(week_count: usize, names: &[&str]) -> Small {
    let (db, first) = testing::configured_guild(&[]);
    let start = Utc.with_ymd_and_hms(2026, 1, 4, 12, 0, 0).unwrap();
    let (season_id, periods) = {
        let conn = db.conn();
        let season_id =
            queries::insert_season(&conn, GUILD, "Szn T", &format_datetime(&start)).unwrap();
        queries::set_period_season(&conn, first, season_id).unwrap();
        queries::close_current_period(&conn, GUILD).unwrap();
        let periods = std::iter::once(first)
            .chain((1..week_count).map(|i| {
                let ws = start + Duration::weeks(i as i64);
                let id = queries::insert_period(
                    &conn,
                    GUILD,
                    &format_datetime(&ws),
                    &format_datetime(&(ws + Duration::weeks(1))),
                )
                .unwrap();
                queries::set_period_season(&conn, id, season_id).unwrap();
                queries::close_current_period(&conn, GUILD).unwrap();
                id
            }))
            .collect();
        (season_id, periods)
    };
    let mut people = People::default();
    for (i, name) in names.iter().enumerate() {
        people.insert(
            i as u64 + 1,
            Person {
                name: (*name).to_string(),
                avatar_png: None,
            },
        );
    }
    Small {
        db,
        season_id,
        periods,
        people,
    }
}

#[derive(Clone, Copy)]
enum Wk {
    Met(i32),
    Missed(i32),
    Loa(i32),
}

impl Small {
    fn weeks(&self, user_id: u64, weeks: &[Option<Wk>]) {
        let conn = self.db.conn();
        for (period, week) in self.periods.iter().zip(weeks) {
            let Some(week) = week else { continue };
            let (count, met, loa) = match *week {
                Wk::Met(c) => (c, true, false),
                Wk::Missed(c) => (c, false, false),
                Wk::Loa(c) => (c, false, true),
            };
            queries::insert_period_result(&conn, *period, user_id, count, met, loa).unwrap();
        }
    }

    fn log(
        &self,
        period: i64,
        message_id: u64,
        user_id: u64,
        kind: &str,
        fires: &[u64],
        photo: bool,
    ) -> i64 {
        let conn = self.db.conn();
        let at = format!("2026-01-0{}T13:00:00+00:00", message_id % 10);
        let log_id = queries::insert_log(&conn, GUILD, user_id, period, kind, &at).unwrap();
        queries::insert_log_message(&conn, message_id, GUILD, CHANNEL, period).unwrap();
        queries::set_log_message(&conn, GUILD, period, kind, &at, CHANNEL, message_id).unwrap();
        for reactor in fires {
            queries::upsert_log_reaction(&conn, message_id, *reactor, &at).unwrap();
        }
        if photo {
            queries::insert_log_attachment(&conn, message_id, GUILD, user_id, "u", "f", &at)
                .unwrap();
        }
        log_id
    }

    fn load(&self) -> Wrapped {
        Wrapped::load(&self.db.conn(), self.season_id, &self.people)
            .unwrap()
            .unwrap()
    }
}

fn wks(spec: &str) -> Vec<Option<Wk>> {
    spec.split_whitespace()
        .map(|t| {
            let (kind, n) = t.split_at(1);
            (kind != "-").then(|| {
                let n = n.parse().unwrap();
                match kind {
                    "M" => Wk::Met(n),
                    "X" => Wk::Missed(n),
                    _ => Wk::Loa(n),
                }
            })
        })
        .collect()
}

fn season(names: &[&str], schedules: &[&str]) -> Wrapped {
    let s = small_season(schedules[0].split_whitespace().count(), names);
    for (i, schedule) in schedules.iter().enumerate() {
        s.weeks(i as u64 + 1, &wks(schedule));
    }
    s.load()
}

fn ranked(w: &Wrapped) -> Vec<(&str, u32, u32, u32)> {
    w.ranked()
        .map(|m| (m.name.as_str(), m.met, m.loa_weeks, m.total))
        .collect()
}

fn mention_list(w: &Wrapped) -> Vec<String> {
    w.members
        .iter()
        .map(|m| format!("<@{}>", m.user_id))
        .collect()
}

const fn wr(count: u32, outcome: GoalOutcome) -> Option<WeekResult> {
    Some(WeekResult { count, outcome })
}

#[cfg(feature = "sim")]
fn last_avatar(people: &People, last: &Member, avatar_png: Option<Vec<u8>>) -> People {
    let mut people = people.clone();
    people.insert(
        last.user_id,
        Person {
            name: last.name.clone(),
            avatar_png,
        },
    );
    people
}

#[cfg(feature = "sim")]
fn gif_info(bytes: &[u8]) -> (u16, u16, gif::Repeat, Vec<u16>) {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(bytes).unwrap();
    let meta = (decoder.width(), decoder.height(), decoder.repeat());
    let mut delays = Vec::new();
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        delays.push(frame.delay);
    }
    (meta.0, meta.1, meta.2, delays)
}

type Case = (
    &'static [&'static str],
    &'static [&'static str],
    fn(&Wrapped),
);

#[test]
fn wrapped_stats_cases() {
    let cases: [Case; 8] = [
        (
            &["NoLoa", "OneLoaMoreWork", "OneLoa", "TwoLoa", "Alpha"],
            &[
                "M4 M4 X1 X1",
                "M5 L0 M5 X1",
                "M4 L0 M4 X1",
                "M6 L0 M6 L0",
                "M4 L0 M4 X1",
            ],
            |w| {
                assert_eq!(
                    ranked(w),
                    [
                        ("NoLoa", 2, 0, 10),
                        ("OneLoaMoreWork", 2, 1, 11),
                        ("Alpha", 2, 1, 9),
                        ("OneLoa", 2, 1, 9),
                        ("TwoLoa", 2, 2, 12),
                    ]
                );
            },
        ),
        (&["Priya"], &["M4 L0 L1 X2"], |w| {
            let m = &w.members[0];
            assert_eq!((m.met, m.missed, m.loa_weeks), (1, 1, 2));
            assert_eq!((m.rate(), w.headline.group_rate()), (0.5, 0.5));
        }),
        (&["Tyler"], &["M4 M4 L0 M5 X1 M4 M4"], |w| {
            let m = &w.members[0];
            assert_eq!((m.streak, m.best, m.best_week), (3, 5, 4));
        }),
        (&["LoaHeavy", "Steady"], &["M4 L0 L0 L0", "M4 M4 X1"], |w| {
            let (heavy, steady) = (w.member(1).unwrap(), w.member(2).unwrap());
            assert_eq!((heavy.met, heavy.missed, heavy.loa_weeks), (1, 0, 3));
            assert_eq!((steady.met, steady.missed, steady.loa_weeks), (2, 1, 0));
            assert_eq!((heavy.rate(), steady.rate() < 1.0), (1.0, true));
            assert_eq!(heavy.rate_cmp(steady), std::cmp::Ordering::Greater);
            assert_eq!(w.most_consistent().name, "LoaHeavy");
        }),
        (&["Tie"], &["M5 M5 X1"], |w| {
            let m = &w.members[0];
            assert_eq!((m.best, m.best_week), (5, 1));
        }),
        (
            &["Alpha", "Bravo", "Charlie"],
            &["M10 X0 X0 X0", "X1 M5 M5 M5", "X0 X0 X0 X0"],
            |w| {
                let led: Vec<usize> = [1, 2, 3].map(|id| w.member(id).unwrap().weeks_led).to_vec();
                let leaders: Vec<u64> = w
                    .race
                    .iter()
                    .map(|week| w.members[week.leader()].user_id)
                    .collect();
                assert_eq!((led, leaders), (vec![2, 2, 0], vec![1, 1, 2, 2]));
            },
        ),
        (&["A", "B"], &["M4 M4", "X1 M4"], |w| {
            let (rw, rh) = images::race_size(w);
            let frame =
                |wi| images::race_frame_svg(w, &images::RaceFrame::Week { wi, t: 1.0 }, rw, rh);
            let (first, second) = (frame(0), frame(1));
            assert!(first.contains("Week 1 of 2"));
            assert!(first.contains(">1</text>") && first.contains(">0</text>"));
            assert!(!first.contains(">2</text>"));
            assert!(second.contains("Week 2 of 2"));
            assert!(second.contains(">2</text>") && second.contains(">1</text>"));
            assert!(!second.contains(">0</text>"));
        }),
        (&["Early", "Late"], &["M4 X1 X1 X1", "- - M4 X2"], |w| {
            let late = w.member(2).unwrap();
            assert_eq!(
                late.weeks,
                [
                    None,
                    None,
                    wr(4, GoalOutcome::Met),
                    wr(2, GoalOutcome::Missed)
                ]
            );
            assert_eq!((late.met, late.missed, late.total), (1, 1, 6));
            assert_eq!(late.rate(), 0.5);
            assert_eq!(w.most_consistent().name, "Late");
            let week1: Vec<(u64, u32, u32)> = w.race[0]
                .rows
                .iter()
                .map(|r| (w.members[r.member].user_id, r.goals, r.loa_weeks))
                .collect();
            assert_eq!(week1, [(1, 1, 0), (2, 0, 0)]);
        }),
    ];
    for (names, schedules, check) in cases {
        check(&season(names, schedules));
    }
}

#[test]
fn race_champion_label_clears_the_week_watermark_on_the_final_frame() {
    fn texts(group: &usvg::Group, out: &mut Vec<(String, usvg::Rect)>) {
        for node in group.children() {
            match node {
                usvg::Node::Group(group) => texts(group, out),
                usvg::Node::Text(text) => {
                    let body: String = text.chunks().iter().map(|c| c.text()).collect();
                    out.push((body, text.abs_bounding_box()));
                }
                _ => {}
            }
        }
    }
    for weeks in [1, 9, 18, 52] {
        let schedule = vec!["M4"; weeks].join(" ");
        let w = season(&["Alpha", "Bravo"], &[&schedule, &schedule]);
        let (rw, rh) = images::race_size(&w);
        let last = images::RaceFrame::Confetti { progress: 1.0 };
        let svg = images::race_frame_svg(&w, &last, rw, rh);
        let tree = usvg::Tree::from_str(&svg, &crate::images::svg_options()).unwrap();
        let mut boxes = Vec::new();
        texts(tree.root(), &mut boxes);
        let find = |body: &str| {
            boxes
                .iter()
                .find(|(text, _)| text == body)
                .unwrap_or_else(|| panic!("{body} missing on the final race frame"))
                .1
        };
        let (label, mark) = (find("Champion!"), find(&format!("W{weeks}")));
        let apart = label.bottom() <= mark.top()
            || mark.bottom() <= label.top()
            || label.right() <= mark.left()
            || mark.right() <= label.left();
        assert!(
            apart,
            "W{weeks}: label {label:?} overlaps watermark {mark:?}"
        );
        // Still inside the card and above the first standings row (its highlight starts at y=94).
        assert!(
            label.right() <= rw as f32 && label.bottom() <= 94.0,
            "{label:?}"
        );
    }
}

#[test]
fn most_hyped_is_the_season_post_with_most_fires() {
    let s = small_season(2, &["A", "B", "C"]);
    s.weeks(1, &wks("M4 M4"));
    let other_period = {
        let conn = s.db.conn();
        let (a, b) = ("2026-02-01T12:00:00+00:00", "2026-02-08T12:00:00+00:00");
        let other_season = queries::insert_season(&conn, GUILD, "Next", a).unwrap();
        let p = queries::insert_period(&conn, GUILD, a, b).unwrap();
        queries::set_period_season(&conn, p, other_season).unwrap();
        queries::close_current_period(&conn, GUILD).unwrap();
        p
    };
    s.log(s.periods[0], 11, 1, "push", &[2, 3], true);
    let winner = s.log(s.periods[0], 12, 2, "legs", &[1, 3, 4], false);
    s.log(s.periods[1], 13, 3, "run", &[1, 2, 4], true);
    s.log(other_period, 14, 1, "bike", &[2, 3, 4, 5, 6], true);
    // Equal fires tie-break to the earliest log id.
    s.log(s.periods[0], 15, 3, "run", &[1, 2, 4], false);

    let h = most_hyped(&s.db.conn(), s.season_id).unwrap().unwrap();
    assert_eq!((h.log_id, h.message_id, h.user_id), (winner, 12, 2));
    assert_eq!((h.period_id, h.fires), (s.periods[0], 3));
    assert_eq!((h.channel_id, h.photo_url.as_deref()), (CHANNEL, None));
    assert_eq!(h.activity_type.as_str(), "legs");
    let w = s.load();
    assert_eq!(w.hyped.as_ref(), Some(&h));
    assert_eq!((w.headline.fires, w.headline.photos), (11, 2));
    let quiet = small_season(1, &["A"]);
    quiet.weeks(1, &wks("M4"));
    quiet.log(quiet.periods[0], 21, 1, "push", &[], false);
    let quiet = quiet.load();
    assert_eq!(quiet.hyped, None);
    let quiet_posts = wrapped_posts(&quiet, &s.people, None).unwrap();
    let has_hyped = quiet_posts.iter().any(|p| p.content.contains("Most hyped"));
    assert!(!has_hyped);
}

#[cfg(feature = "sim")]
fn demo_wrapped() -> (crate::sim::seed::Seeded, Wrapped) {
    let seeded = demo_season();
    let w = {
        let conn = seeded.db.conn();
        let season_id = queries::get_current_season(&conn, seeded.guild_id)
            .unwrap()
            .unwrap()
            .id;
        Wrapped::load(&conn, season_id, &seeded.people)
            .unwrap()
            .unwrap()
    };
    (seeded, w)
}

#[cfg(feature = "sim")]
#[test]
fn demo_season_matches_expected_standings_and_hyped() {
    let (seeded, w) = demo_wrapped();
    assert_eq!(
        (w.season_name.as_str(), w.weeks.len(), w.members.len()),
        ("Szn 3", 17, 7)
    );
    let conn = seeded.db.conn();
    for (user_id, total, met, missed, loa) in
        queries::get_season_user_stats(&conn, seeded.guild_id, Some(w.season_id)).unwrap()
    {
        let m = w.member(user_id).unwrap();
        assert_eq!(
            (m.total, m.met, m.missed, m.loa_weeks),
            (total as u32, met as u32, missed as u32, loa as u32)
        );
    }
    assert_eq!(
        ranked(&w),
        [
            ("well-horse", 14, 0, 73),
            ("endeared-wombat", 13, 0, 82),
            ("exceeding-bluebill", 13, 3, 73),
            ("sinewy-bitterling", 11, 1, 69),
            ("endless-horntail", 7, 0, 53),
            ("central-boxer", 5, 0, 52),
            ("ubiquitous-stonechat", 5, 2, 30),
        ]
    );
    assert_eq!(w.last_place().name, "ubiquitous-stonechat");
    let hyped = w.hyped.as_ref().unwrap();
    assert_eq!(
        (hyped.user_id, hyped.activity_type.as_str(), hyped.fires),
        (200000000000000001, "upper", 6)
    );
    assert_eq!(w.week_index(hyped.period_id), Some(0));
    assert!(hyped.photo_url.is_some() && seeded.photos.contains_key(&hyped.log_id));
}

#[cfg(feature = "sim")]
fn pixel(png: &[u8], x: u32, y: u32) -> (u8, u8, u8) {
    let p = Pixmap::decode_png(png).unwrap().pixel(x, y).unwrap();
    (p.red(), p.green(), p.blue())
}

#[cfg(feature = "sim")]
fn solid_png((r, g, b): (u8, u8, u8)) -> Vec<u8> {
    let mut pixmap = Pixmap::new(64, 64).unwrap();
    pixmap.fill(resvg::tiny_skia::Color::from_rgba8(r, g, b, 255));
    pixmap.encode_png().unwrap()
}

#[cfg(feature = "sim")]
#[test]
fn avatars_and_hyped_photos_are_drawn_or_fall_back() {
    let (seeded, w) = demo_wrapped();
    let last = w.last_place();
    let baseline = images::last_place_png(&w, &seeded.people).unwrap();
    let people = last_avatar(&seeded.people, last, Some(solid_png((0, 255, 0))));
    assert_ne!(pixel(&baseline, 72, 90), (0, 255, 0));
    assert_eq!(
        pixel(&images::last_place_png(&w, &people).unwrap(), 72, 90),
        (0, 255, 0)
    );

    let hyped = w.hyped.as_ref().unwrap();
    let photo = solid_png((255, 0, 255));
    let drawn = images::hyped_png(&w, hyped, &people, Some(&photo)).unwrap();
    assert_eq!(pixel(&drawn, 455, 160), (255, 0, 255));
    let placeholder = images::hyped_png(&w, hyped, &people, None).unwrap();
    let expected = pixel(&placeholder, 455, 160);
    assert_ne!(expected, (255, 0, 255));

    let no_avatar = last_avatar(&seeded.people, last, None);
    let clean = pixel(&images::last_place_png(&w, &no_avatar).unwrap(), 72, 90);
    let corrupt = [
        b"\x89PNG\r\n\x1a\nnot actually a png".to_vec(),
        vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 0],
        b"GIF89a broken".to_vec(),
        b"RIFF\0\0\0\0WEBP broken".to_vec(),
    ];
    for bytes in corrupt {
        let broken = last_avatar(&seeded.people, last, Some(bytes.clone()));
        let png = images::last_place_png(&w, &broken).unwrap();
        assert_eq!(pixel(&png, 72, 90), clean);
        let png = images::hyped_png(&w, hyped, &broken, Some(&bytes)).unwrap();
        assert_eq!(pixel(&png, 455, 160), expected);
    }
}

fn synthetic_wrapped(members: usize, weeks: usize) -> Wrapped {
    let names: Vec<String> = (0..members)
        .map(|i| format!("Member {:02}", i + 1))
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let s = small_season(weeks, &names);
    {
        let conn = s.db.conn();
        for i in 0..members {
            for (wi, &period) in s.periods.iter().enumerate() {
                let count = 4 + ((i * 7 + wi * 3) % 6) as i32;
                let met = (i + wi) % 5 != 0;
                queries::insert_period_result(&conn, period, i as u64 + 1, count, met, false)
                    .unwrap();
            }
        }
    }
    s.load()
}

#[cfg(feature = "sim")]
#[test]
fn gifs_are_deterministic_looping_and_under_the_limit() {
    let (seeded, w) = demo_wrapped();
    let (base_w, base_h) = images::race_size(&w);
    let max = images::MAX_GIF_BYTES;
    let race = images::race_gif(&w).unwrap();
    assert!(race.len() < max, "{} bytes", race.len());
    assert_eq!(race, images::race_gif(&w).unwrap());
    let (width, height, repeat, delays) = gif_info(&race);
    assert_eq!((width, height), (base_w as u16, base_h as u16));
    assert_eq!(repeat, gif::Repeat::Infinite);
    let expected_frames = 17 * images::RACE_TWEEN_FRAMES + images::RACE_CONFETTI_FRAMES;
    assert_eq!(delays.len(), expected_frames);
    assert_eq!(&delays[..6], &[7, 7, 7, 7, 7, 28]);
    assert_eq!(delays[delays.len() - 1], 7 * (1 + 40));

    let podium = images::podium_gif(&w, &seeded.people).unwrap();
    assert!(podium.len() < max, "{} bytes", podium.len());
    assert_eq!(podium, images::podium_gif(&w, &seeded.people).unwrap());
    let (width, height, repeat, delays) = gif_info(&podium);
    assert_eq!(repeat, gif::Repeat::Infinite);
    assert!(width <= 600 && height <= 380 && delays.len() > 1);

    let big = synthetic_wrapped(52, 36);
    let (_, base_h) = images::race_size(&big);
    let bytes = images::race_gif(&big).unwrap();
    assert!(bytes.len() < max, "{} bytes", bytes.len());
    let (width, height, _, _) = gif_info(&bytes);
    assert!(width <= 600 && height < base_h as u16);
}

#[cfg(feature = "sim")]
#[test]
fn wrapped_posts_are_the_full_sequence_and_deterministic() {
    let (seeded, w) = demo_wrapped();
    let photo = seeded.photos.get(&w.hyped.as_ref().unwrap().log_id);
    let posts = wrapped_posts(&w, &seeded.people, photo.as_deref()).unwrap();
    assert_eq!(
        posts,
        wrapped_posts(&w, &seeded.people, photo.as_deref()).unwrap()
    );
    assert_eq!(posts.len(), 9);
    assert!(posts[0].files.is_empty());
    assert_eq!(
        posts[0].content,
        format!(
            "{}\n**Szn 3** has ended — and with it, we now have our final results as follows:",
            mention_list(&w).join(" ")
        )
    );
    let summary: Vec<_> = posts[1..]
        .iter()
        .map(|p| {
            (
                p.content.split_whitespace().next().unwrap(),
                p.files[0].name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("🏁", "wrapped.png"),
            ("🔥", "most_hyped.png"),
            ("🎯", "most_consistent.png"),
            ("🪪", "everyone.png"),
            ("🪦", "last_place.png"),
            ("📈", "race.gif"),
            ("🏆", "champion.gif"),
            ("📊", "standings.png"),
        ]
    );
    assert_eq!(posts[1].content, "🏁 **Szn 3 Wrapped**");
    let last_id = w.standings.last().map(|&i| w.members[i].user_id).unwrap();
    let last_post = format!("🪦 **Last place**: <@{}>", last_id);
    assert_eq!(posts[5].content, last_post);
    let champion = w.champion().user_id;
    let champion_post = format!("🏆 **Szn 3 champion: <@{}>**", champion);
    assert_eq!(posts[7].content, champion_post);
    for post in &posts[1..] {
        let f = &post.files[0];
        assert!(!f.bytes.is_empty(), "{}", f.name);
        if f.name.ends_with(".png") {
            Pixmap::decode_png(&f.bytes).unwrap();
        } else {
            gif_info(&f.bytes);
        }
    }
}

#[test]
fn lead_in_splits_large_seasons_within_the_content_limit() {
    let w = synthetic_wrapped(400, 1);
    let posts = lead_in_posts(&w);
    assert!(posts.len() > 1, "expected the mentions to split");
    let suffix = format!("\n**{}**{}", w.season_name, super::posts::ENDING_SUFFIX);
    assert!(posts.iter().all(|p| p.files.is_empty()));
    assert!(
        posts.iter().all(|p| p.content.chars().count() <= 2000),
        "post exceeds Discord's limit"
    );
    assert!(posts[0].content.ends_with(&suffix));
    assert!(posts[1..].iter().all(|p| !p.content.contains("has ended")));
    let mut got: Vec<String> = posts
        .iter()
        .flat_map(|p| {
            p.content
                .strip_suffix(&suffix)
                .unwrap_or(&p.content)
                .split_whitespace()
                .map(str::to_string)
        })
        .collect();
    let mut expected = mention_list(&w);
    got.sort();
    expected.sort();
    assert_eq!(got, expected);
}

#[test]
fn fuzzed_season_results_keep_stats_invariants() {
    let mut rng = Mulberry32::new(0x51_7c_c1_b7u32);
    for _ in 0..16 {
        let members = 1 + (rng.next_f64() * 8.0) as usize;
        let weeks = 1 + (rng.next_f64() * 10.0) as usize;
        const NAMES: [&str; 8] = ["A", "B", "C", "D", "E", "F", "G", "H"];
        let s = small_season(weeks, &NAMES[..members]);
        {
            let conn = s.db.conn();
            for i in 0..members {
                for (wi, &period) in s.periods.iter().enumerate() {
                    if wi > 0 && (rng.next_f64() * 4.0) as u32 == 0 {
                        continue;
                    }
                    let count = (rng.next_f64() * 8.0) as i32;
                    let loa = (rng.next_f64() * 7.0) as u32 == 0;
                    let met = !loa && (rng.next_f64() * 3.0) as u32 != 0;
                    queries::insert_period_result(&conn, period, i as u64 + 1, count, met, loa)
                        .unwrap();
                }
            }
        }
        let stats = queries::get_season_user_stats(&s.db.conn(), GUILD, Some(s.season_id)).unwrap();
        let w = s.load();
        assert_eq!((w.members.len(), w.race.len()), (members, weeks));
        let mut places = w.standings.clone();
        let mut consistent = w.consistent.clone();
        places.sort_unstable();
        consistent.sort_unstable();
        assert!(places == consistent && places == (0..members).collect::<Vec<_>>());
        for &(user_id, total, met, missed, loa) in &stats {
            let index = w.members.iter().position(|m| m.user_id == user_id).unwrap();
            let m = &w.members[index];
            let expected = (total as u32, met as u32, missed as u32, loa as u32);
            assert_eq!((m.total, m.met, m.missed, m.loa_weeks), expected);
            assert!((0.0..=1.0).contains(&m.rate()));
            assert!((1..=w.members.len()).contains(&m.place));
            assert!((1..=weeks).contains(&m.best_week));
            let rows = &w.race.last().unwrap().rows;
            let last = rows.iter().find(|r| r.member == index).unwrap();
            assert_eq!(
                (last.goals, last.loa_weeks, last.total),
                (met as u32, loa as u32, total as u32)
            );
        }
        assert_eq!(
            w.headline.total,
            stats.iter().map(|s| s.1 as u32).sum::<u32>()
        );
        assert!((0.0..=1.0).contains(&w.headline.group_rate()));
    }
}

#[test]
fn fuzzed_photo_bytes_are_rejected_without_panicking() {
    let mut rng = Mulberry32::new(0x1234_5678u32);
    let magics: [&[u8]; 4] = [
        b"\x89PNG\r\n\x1a\n",
        &[0xFF, 0xD8, 0xFF],
        b"GIF89a",
        b"RIFF\0\0\0\0WEBP",
    ];
    for _ in 0..200 {
        let len = (rng.next_f64() * 96.0) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| (rng.next_f64() * 256.0) as u8).collect();
        assert!(images::data_uri(&bytes).is_none());
        let mut prefixed = magics[len % magics.len()].to_vec();
        prefixed.extend_from_slice(&bytes);
        assert!(images::data_uri(&prefixed).is_none());
    }
}

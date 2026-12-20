use chrono::{DateTime, Duration, TimeZone, Utc};
use std::collections::HashMap;

use crate::core::{People, Person};
use crate::db::Database;
use crate::db::gym::queries;
use crate::db::gym::schema::{DEFAULT_ACTIVITY_GROUPS, DEFAULT_ACTIVITY_TYPES};
use crate::images::render_svg_to_png;
use crate::util::loa;
use crate::util::time::format_datetime;

pub struct Seeded {
    pub db: Database,
    pub guild_id: u64,
    pub channel_id: u64,
    pub people: People,
    pub photos: HashMap<i64, Vec<u8>>,
    pub now: DateTime<Utc>,
}

const GUILD_ID: u64 = 100_000_000_000_000_001;
const CHANNEL_ID: u64 = 100_000_000_000_000_002;
const USER_ID_BASE: u64 = 200_000_000_000_000_000;
const MESSAGE_ID_BASE: u64 = 300_000_000_000_000_000;
const VOTE_MESSAGE_ID_BASE: u64 = 400_000_000_000_000_000;
const ROLLOVER_HOUR: u32 = 12;
const DEFAULT_GOAL: i32 = 4;
const SEASON_WEEKS: usize = 17;
const SEED: u32 = 0x5EED_2026;

struct Persona {
    name: &'static str,
    goal: i32,
    skill: f64,
    color: &'static str,
    loa_weeks: &'static [usize],
}

const PEOPLE: [Persona; 7] = [
    Persona {
        name: "Adam",
        goal: 4,
        skill: 0.80,
        color: "#5865f2",
        loa_weeks: &[],
    },
    Persona {
        name: "Marco",
        goal: 4,
        skill: 0.76,
        color: "#eb459e",
        loa_weeks: &[],
    },
    Persona {
        name: "Jess",
        goal: 3,
        skill: 0.72,
        color: "#3ba55d",
        loa_weeks: &[],
    },
    Persona {
        name: "Priya",
        goal: 4,
        skill: 0.88,
        color: "#d4a72c",
        loa_weeks: &[8, 9, 10],
    },
    Persona {
        name: "Tyler",
        goal: 4,
        skill: 0.58,
        color: "#ed4245",
        loa_weeks: &[12],
    },
    Persona {
        name: "Dani",
        goal: 3,
        skill: 0.64,
        color: "#1abc9c",
        loa_weeks: &[],
    },
    Persona {
        name: "Chris",
        goal: 4,
        skill: 0.42,
        color: "#e67e22",
        loa_weeks: &[],
    },
];

const TYPES: [&str; 7] = ["push", "pull", "legs", "run", "upper", "hiit", "bike"];

struct Mulberry32 {
    state: u32,
}

impl Mulberry32 {
    fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6D2B_79F5);
        let mut t = self.state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        let summed = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        t ^= summed;
        ((t ^ (t >> 14)) as f64) / 4_294_967_296.0
    }
}

fn user_id(persona_idx: usize) -> u64 {
    USER_ID_BASE + persona_idx as u64 + 1
}

/// A generated workout photo for a log, tinted with the persona's color.
pub(crate) fn photo_for(user: u64, log_id: i64) -> Vec<u8> {
    let color = user
        .checked_sub(USER_ID_BASE + 1)
        .and_then(|idx| PEOPLE.get(idx as usize))
        .map_or("#4f545c", |persona| persona.color);
    generate_photo(log_id, color)
}

fn generate_photo(log_id: i64, color: &str) -> Vec<u8> {
    let cx = 30 + ((log_id * 37) % 68);
    let cy = 30 + ((log_id * 53) % 48);
    let r = 18 + ((log_id * 11) % 18);
    let shape = match log_id % 3 {
        0 => format!(
            r##"<circle cx="{}" cy="{}" r="{}" fill="#ffffff" fill-opacity="0.35"/>"##,
            cx, cy, r
        ),
        1 => format!(
            r##"<rect x="{}" y="{}" width="{}" height="{}" rx="8" fill="#ffffff" fill-opacity="0.35" transform="rotate({} {} {})"/>"##,
            cx - r,
            cy - r,
            r * 2,
            r * 2,
            (log_id * 7) % 90,
            cx,
            cy
        ),
        _ => format!(
            r##"<path d="M{} {} L{} {} L{} {} Z" fill="#ffffff" fill-opacity="0.35"/>"##,
            cx,
            cy - r,
            cx + r,
            cy + r,
            cx - r,
            cy + r
        ),
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128" viewBox="0 0 128 128"><rect width="128" height="128" fill="{}"/><rect width="128" height="128" fill="#000000" fill-opacity="0.25"/>{}<rect x="0" y="104" width="128" height="24" fill="#000000" fill-opacity="0.45"/><text x="8" y="121" font-family="DejaVu Sans" font-size="12" fill="#ffffff">#{}</text></svg>"##,
        color, shape, log_id
    );
    render_svg_to_png(&svg, 128, 128).expect("failed to render seed photo")
}

pub fn demo_season() -> Seeded {
    let guild_id = GUILD_ID;
    let channel_id = CHANNEL_ID;
    let season_start = Utc
        .with_ymd_and_hms(2026, 8, 23, ROLLOVER_HOUR, 0, 0)
        .unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();

    let db = Database::open_in_memory().expect("failed to open in-memory database");
    let mut people = People::default();
    for (idx, persona) in PEOPLE.iter().enumerate() {
        people.insert(
            user_id(idx),
            Person {
                name: persona.name.to_string(),
                avatar_png: None,
            },
        );
    }
    let mut photos: HashMap<i64, Vec<u8>> = HashMap::new();
    let mut rng = Mulberry32::new(SEED);
    let mut message_seq = 0u64;
    let mut vote_seq = 0u64;

    {
        let conn = db.conn();

        queries::insert_guild_config(&conn, guild_id, channel_id).unwrap();
        queries::update_default_goal(&conn, guild_id, DEFAULT_GOAL).unwrap();
        queries::update_rollover_hour(&conn, guild_id, ROLLOVER_HOUR).unwrap();
        for activity_type in DEFAULT_ACTIVITY_TYPES {
            queries::insert_activity_type(&conn, guild_id, activity_type).unwrap();
        }
        for (group_name, types) in DEFAULT_ACTIVITY_GROUPS {
            queries::insert_activity_group(&conn, guild_id, group_name).unwrap();
            for activity_type in *types {
                queries::assign_type_to_group(&conn, guild_id, activity_type, group_name).unwrap();
            }
        }
        queries::update_guild_started(&conn, guild_id, true).unwrap();

        let activity_types = queries::get_activity_types(&conn, guild_id).unwrap();
        let changed_at = format_datetime(&(season_start - Duration::days(3)));
        for (idx, persona) in PEOPLE.iter().enumerate() {
            let uid = user_id(idx);
            queries::insert_user(&conn, guild_id, uid, DEFAULT_GOAL).unwrap();
            for activity_type in &activity_types {
                queries::set_user_type_total(&conn, guild_id, uid, activity_type, 0).unwrap();
            }
            if persona.goal != DEFAULT_GOAL {
                queries::update_user_total_goal(&conn, guild_id, uid, persona.goal).unwrap();
                queries::record_goal_change(
                    &conn,
                    guild_id,
                    uid,
                    &changed_at,
                    &format!("total goal → {}/week", persona.goal),
                )
                .unwrap();
            }
        }

        let szn1_start = season_start - Duration::weeks(16);
        let szn1_end = season_start - Duration::weeks(8);
        queries::insert_season(&conn, guild_id, "Szn 1", &format_datetime(&szn1_start)).unwrap();
        queries::close_current_season(&conn, guild_id, &format_datetime(&szn1_end)).unwrap();

        queries::insert_season(&conn, guild_id, "Szn 2", &format_datetime(&szn1_end)).unwrap();
        queries::close_current_season(&conn, guild_id, &format_datetime(&season_start)).unwrap();

        let szn3_id =
            queries::insert_season(&conn, guild_id, "Szn 3", &format_datetime(&season_start))
                .unwrap();

        for (idx, persona) in PEOPLE.iter().enumerate() {
            if persona.loa_weeks.is_empty() {
                continue;
            }
            let first_week = persona.loa_weeks[0];
            let weeks = persona.loa_weeks.len() as i64;
            let loa_start = season_start + Duration::weeks((first_week - 1) as i64);
            let loa_end = loa::loa_end(loa_start, weeks);
            let requested_at = loa_start - Duration::days(2);
            let vote_ends_at = loa_start - Duration::days(1);
            let loa_id = queries::insert_loa_request(
                &conn,
                guild_id,
                user_id(idx),
                &format_datetime(&requested_at),
                weeks,
                channel_id,
                &format_datetime(&vote_ends_at),
                &format_datetime(&loa_start),
                &format_datetime(&loa_end),
            )
            .unwrap();
            vote_seq += 1;
            queries::set_loa_vote_message(&conn, loa_id, VOTE_MESSAGE_ID_BASE + vote_seq).unwrap();
            queries::resolve_loa(&conn, loa_id, "approved").unwrap();
        }

        struct LogPlan {
            persona_idx: usize,
            activity_type: &'static str,
            fires: usize,
            has_photo: bool,
        }

        for week in 1..=SEASON_WEEKS {
            let week_start = season_start + Duration::weeks((week - 1) as i64);
            let week_end = week_start + Duration::weeks(1);
            let week_start_str = format_datetime(&week_start);
            let week_end_str = format_datetime(&week_end);
            let period_id =
                queries::insert_period(&conn, guild_id, &week_start_str, &week_end_str).unwrap();
            queries::set_period_season(&conn, period_id, szn3_id).unwrap();

            let mut plans = Vec::new();
            for (idx, persona) in PEOPLE.iter().enumerate() {
                let on_loa = persona.loa_weeks.contains(&week);
                let count = if on_loa {
                    if rng.next() < 0.6 { 0 } else { 1 }
                } else if rng.next() < persona.skill {
                    persona.goal + (rng.next() * 3.0).floor() as i32
                } else {
                    (rng.next() * persona.goal as f64).floor() as i32
                };
                for _ in 0..count {
                    let a = rng.next();
                    let b = rng.next();
                    let type_idx =
                        ((a * b * TYPES.len() as f64).floor() as usize).min(TYPES.len() - 1);
                    let r = rng.next();
                    let fires = ((r * r * r * r) * 14.0).floor() as usize;
                    let has_photo = rng.next() < 0.7;
                    plans.push(LogPlan {
                        persona_idx: idx,
                        activity_type: TYPES[type_idx],
                        fires,
                        has_photo,
                    });
                }
            }

            let total_logs = plans.len() as i64;
            let span_secs = 7 * 24 * 3600 - 120;
            for (pos, plan) in plans.iter().enumerate() {
                let offset = if total_logs > 1 {
                    pos as i64 * span_secs / (total_logs - 1)
                } else {
                    0
                };
                let logged_at = week_start + Duration::seconds(30 + offset);
                let logged_at_str = format_datetime(&logged_at);
                let uid = user_id(plan.persona_idx);
                let log_id = queries::insert_log(
                    &conn,
                    guild_id,
                    uid,
                    period_id,
                    plan.activity_type,
                    &logged_at_str,
                )
                .unwrap();

                message_seq += 1;
                let message_id = MESSAGE_ID_BASE + message_seq;
                queries::insert_log_message(&conn, message_id, guild_id, channel_id, period_id)
                    .unwrap();
                queries::set_log_message(
                    &conn,
                    guild_id,
                    period_id,
                    plan.activity_type,
                    &logged_at_str,
                    channel_id,
                    message_id,
                )
                .unwrap();

                if plan.has_photo {
                    let filename = format!("workout_{}.png", log_id);
                    let url = format!(
                        "https://cdn.discordapp.com/attachments/{}/{}/{}",
                        channel_id, message_id, filename
                    );
                    let uploaded_at = format_datetime(&(logged_at + Duration::seconds(2)));
                    queries::insert_log_attachment(
                        &conn,
                        message_id,
                        guild_id,
                        uid,
                        &url,
                        &filename,
                        &uploaded_at,
                    )
                    .unwrap();
                    let photo = generate_photo(log_id, PEOPLE[plan.persona_idx].color);
                    photos.insert(log_id, photo);
                }

                let others: Vec<usize> = (0..PEOPLE.len())
                    .filter(|idx| *idx != plan.persona_idx)
                    .collect();
                let reactor_count = plan.fires.min(others.len());
                let start = (log_id as usize) % others.len();
                for k in 0..reactor_count {
                    let reactor_idx = others[(start + k) % others.len()];
                    let reacted_at =
                        format_datetime(&(logged_at + Duration::minutes(k as i64 + 1)));
                    queries::upsert_log_reaction(
                        &conn,
                        message_id,
                        user_id(reactor_idx),
                        &reacted_at,
                    )
                    .unwrap();
                }
            }

            let mut user_ids = queries::get_users(&conn, guild_id).unwrap();
            user_ids.sort_unstable();
            let mut users_data = Vec::new();
            for uid in user_ids {
                let total = queries::get_user_period_count(&conn, period_id, uid).unwrap();
                let type_counts =
                    queries::get_user_period_type_counts(&conn, period_id, uid).unwrap();
                let goal_met = queries::evaluate_goal_met(&conn, guild_id, uid, period_id).unwrap();
                users_data.push((uid, total, goal_met, type_counts));
            }

            for (uid, total, goal_met, type_counts) in &users_data {
                let on_loa =
                    queries::get_active_loa_for_user(&conn, guild_id, *uid, &week_start_str)
                        .unwrap()
                        .is_some();
                queries::insert_period_result(
                    &conn,
                    period_id,
                    *uid,
                    *total,
                    if on_loa { false } else { *goal_met },
                    on_loa,
                )
                .unwrap();
                let mut type_counts: Vec<_> = type_counts.iter().collect();
                type_counts.sort_by(|a, b| a.0.cmp(b.0));
                for (activity_type, count) in &type_counts {
                    queries::insert_period_type_count(
                        &conn,
                        period_id,
                        *uid,
                        activity_type,
                        **count,
                    )
                    .unwrap();
                }
                let achieved_delta = if !on_loa && *goal_met { 1 } else { 0 };
                let missed_delta = if !on_loa && !*goal_met { 1 } else { 0 };
                queries::update_user_totals(
                    &conn,
                    guild_id,
                    *uid,
                    *total,
                    achieved_delta,
                    missed_delta,
                )
                .unwrap();
                for (activity_type, count) in &type_counts {
                    queries::increment_user_type_total(
                        &conn,
                        guild_id,
                        *uid,
                        activity_type,
                        **count,
                    )
                    .unwrap();
                }
            }

            queries::close_current_period(&conn, guild_id).unwrap();
        }

        let current_start = season_start + Duration::weeks(SEASON_WEEKS as i64);
        let current_end = current_start + Duration::weeks(1);
        let current_period_id = queries::insert_period(
            &conn,
            guild_id,
            &format_datetime(&current_start),
            &format_datetime(&current_end),
        )
        .unwrap();
        queries::set_period_season(&conn, current_period_id, szn3_id).unwrap();
    }

    Seeded {
        db,
        guild_id,
        channel_id,
        people,
        photos,
        now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use rusqlite::types::ValueRef;

    fn cell(value: ValueRef<'_>) -> String {
        match value {
            ValueRef::Null => "NULL".to_string(),
            ValueRef::Integer(i) => i.to_string(),
            ValueRef::Real(f) => f.to_string(),
            ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            ValueRef::Blob(bytes) => format!("blob:{}", bytes.len()),
        }
    }

    fn dump(conn: &Connection) -> Vec<(String, Vec<Vec<String>>)> {
        let mut tables: Vec<String> = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        tables.sort();

        let mut out = Vec::new();
        for table in tables {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM \"{}\" ORDER BY rowid", table))
                .unwrap();
            let column_count = stmt.column_count();
            let rows = stmt
                .query_map([], |row| {
                    let mut values = Vec::with_capacity(column_count);
                    for idx in 0..column_count {
                        values.push(cell(row.get_ref(idx)?));
                    }
                    Ok(values)
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            out.push((table, rows));
        }
        out
    }

    #[test]
    fn demo_season_is_deterministic() {
        let first = demo_season();
        let second = demo_season();

        let dump_first = dump(&first.db.conn());
        let dump_second = dump(&second.db.conn());
        assert_eq!(dump_first, dump_second);
        assert_eq!(first.photos, second.photos);
        assert_eq!(first.now, second.now);
    }

    #[test]
    fn seeded_totals_match_closed_period_results() {
        let seeded = demo_season();
        let conn = seeded.db.conn();

        let season = queries::get_current_season(&conn, seeded.guild_id)
            .unwrap()
            .unwrap();
        assert_eq!(season.name, "Szn 3");
        assert_eq!(
            queries::get_completed_period_count(&conn, seeded.guild_id, Some(season.id)).unwrap(),
            SEASON_WEEKS as i32
        );

        let current = queries::get_current_period(&conn, seeded.guild_id)
            .unwrap()
            .unwrap();
        assert_eq!(current.start_time, "2026-12-20T12:00:00+00:00");
        assert_eq!(current.end_time, "2026-12-27T12:00:00+00:00");

        let users = queries::get_users(&conn, seeded.guild_id).unwrap();
        assert_eq!(users.len(), PEOPLE.len());

        let season_stats: HashMap<u64, (i32, i32, i32, i32)> =
            queries::get_season_user_stats(&conn, seeded.guild_id, Some(season.id))
                .unwrap()
                .into_iter()
                .map(|(uid, total, met, missed, loa)| (uid, (total, met, missed, loa)))
                .collect();

        for uid in users {
            assert_eq!(
                queries::get_user_period_count(&conn, current.id, uid).unwrap(),
                0
            );

            let (total, met, missed): (i32, i32, i32) = conn
                .query_row(
                    "SELECT
                        COALESCE(SUM(pr.total_count), 0),
                        COALESCE(SUM(CASE WHEN pr.loa_exempt = 0 AND pr.goal_met = 1 THEN 1 ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN pr.loa_exempt = 0 AND pr.goal_met = 0 THEN 1 ELSE 0 END), 0)
                     FROM gym_period_results pr
                     JOIN gym_periods p ON pr.period_id = p.id
                     WHERE p.guild_id = ? AND p.season_id = ? AND p.is_current = 0 AND pr.user_id = ?",
                    rusqlite::params![seeded.guild_id, season.id, uid],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            let totals: (i32, i32, i32) = conn
                .query_row(
                    "SELECT total_count, achieved_goals, missed_goals FROM gym_user_totals WHERE guild_id = ? AND user_id = ?",
                    rusqlite::params![seeded.guild_id, uid],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(totals, (total, met, missed));

            let stats = season_stats.get(&uid).copied().unwrap_or_default();
            assert_eq!((stats.0, stats.1, stats.2), (total, met, missed));
        }
    }
}

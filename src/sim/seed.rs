use chrono::{DateTime, Duration, TimeZone, Utc};

use crate::core::People;
use crate::core::Person;
use crate::core::rollover::archive_period;
use crate::db::Database;
use crate::db::gym::models::{LoaStatus, Period, VoteTable};
use crate::db::gym::queries as q;
use crate::util::loa;
use crate::util::rng::Mulberry32;
use crate::util::time::format_datetime;

use super::SEASON_WEEKS;
use super::people::{ACTIVITY_TYPES, Persona, generate_people};
use super::photos::{self, Photos};

pub struct Seeded {
    pub db: Database,
    pub guild_id: u64,
    pub channel_id: u64,
    pub people: People,
    pub personas: Vec<Persona>,
    pub photos: Photos,
    pub now: DateTime<Utc>,
}

impl Seeded {
    pub(crate) fn photo_for(&mut self, user_id: u64, log_id: i64) -> Vec<u8> {
        let persona = self
            .personas
            .iter()
            .find(|p| p.user_id() == user_id)
            .cloned();
        let bytes = photos::generate(persona.as_ref(), log_id);
        self.photos.put(log_id, persona, bytes.clone());
        bytes
    }
}

const GUILD_ID: u64 = 100_000_000_000_000_001;
const CHANNEL_ID: u64 = 100_000_000_000_000_002;
const MESSAGE_ID_BASE: u64 = 300_000_000_000_000_000;
const VOTE_MESSAGE_ID_BASE: u64 = 400_000_000_000_000_000;
const ROLLOVER_HOUR: u32 = 12;
const DEFAULT_GOAL: i32 = 4;

/// Seeds the default demo season.
pub fn demo_season() -> Seeded {
    demo_season_with(super::DEMO_SEED, super::DEMO_PEOPLE)
}

/// Seeds a Szn 3 season followed by an empty current week for `seed` and `people_count` people.
pub fn demo_season_with(seed: u64, people_count: usize) -> Seeded {
    let season_start = Utc
        .with_ymd_and_hms(2026, 8, 23, ROLLOVER_HOUR, 0, 0)
        .unwrap();
    let current = Utc
        .with_ymd_and_hms(2026, 12, 20, ROLLOVER_HOUR, 0, 0)
        .unwrap();
    let now = current + Duration::minutes(5);
    let personas = generate_people(seed, people_count);
    let mut people = People::default();
    for persona in &personas {
        let avatar_png = (!cfg!(feature = "sim-fuzz")).then(|| persona.avatar_png());
        people.insert(
            persona.user_id(),
            Person {
                name: persona.name().to_string(),
                avatar_png,
            },
        );
    }

    let db = Database::open_in_memory().expect("failed to open in-memory database");
    let mut photos = Photos::default();
    let mut rng = Mulberry32::from_u64(seed);
    {
        let conn = db.conn();
        let g = GUILD_ID;
        let ch = CHANNEL_ID;
        let fmt = |dt: DateTime<Utc>| format_datetime(&dt);
        q::insert_guild_config(&conn, g, ch).unwrap();
        q::update_default_goal(&conn, g, DEFAULT_GOAL).unwrap();
        q::update_rollover_hour(&conn, g, ROLLOVER_HOUR).unwrap();
        q::initialize_activity_defaults(&conn, g).unwrap();
        q::update_guild_started(&conn, g, true).unwrap();

        for persona in &personas {
            let uid = persona.user_id();
            q::insert_user(&conn, g, uid, DEFAULT_GOAL).unwrap();
            if persona.goal() != DEFAULT_GOAL {
                q::update_user_total_goal(&conn, g, uid, persona.goal()).unwrap();
                let note = format!("total goal → {}/week", persona.goal());
                q::record_goal_change(&conn, g, uid, &fmt(season_start - Duration::days(3)), &note)
                    .unwrap();
            }
        }

        let season =
            |name: &str, at: DateTime<Utc>| q::insert_season(&conn, g, name, &fmt(at)).unwrap();
        let close = |at: DateTime<Utc>| q::close_current_season(&conn, g, &fmt(at)).unwrap();
        let szn1 = season_start - Duration::weeks(16);
        let szn2 = season_start - Duration::weeks(8);
        season("Szn 1", szn1);
        close(szn2);
        season("Szn 2", szn2);
        close(season_start);
        let szn3 = season("Szn 3", season_start);

        for persona in &personas {
            let Some(&first) = persona.loa_weeks.first() else {
                continue;
            };
            let len = persona.loa_weeks.len() as i64;
            let start = season_start + Duration::weeks(first as i64 - 1);
            let (requested, ends, starts) = (
                fmt(start - Duration::days(2)),
                fmt(start - Duration::days(1)),
                fmt(start),
            );
            let id = q::insert_loa_request(
                &conn,
                g,
                persona.user_id(),
                &requested,
                len,
                ch,
                &ends,
                &starts,
                &fmt(loa::loa_end(start, len)),
            )
            .unwrap();
            q::set_vote_message(&conn, VoteTable::Loa, id, VOTE_MESSAGE_ID_BASE + id as u64)
                .unwrap();
            q::resolve_loa(&conn, id, LoaStatus::Approved).unwrap();
        }

        for week in 1..=SEASON_WEEKS {
            let week_start = season_start + Duration::weeks(week as i64 - 1);
            let week_end = week_start + Duration::weeks(1);
            let period_id = q::insert_period(&conn, g, &fmt(week_start), &fmt(week_end)).unwrap();
            q::set_period_season(&conn, period_id, szn3).unwrap();

            let mut plans: Vec<(&Persona, &'static str, usize, bool)> = Vec::new();
            for p in &personas {
                let goal = p.goal();
                let count: i32 = if p.loa_weeks.contains(&week) {
                    i32::from(rng.next_f64() >= 0.6)
                } else if rng.next_f64() < p.skill {
                    goal + (rng.next_f64() * 3.0).floor() as i32
                } else {
                    (rng.next_f64() * goal as f64).floor() as i32
                };
                for _ in 0..count {
                    let ty = if rng.next_f64() < 0.55 {
                        p.focus
                    } else {
                        let pick = rng.next_f64() * rng.next_f64() * ACTIVITY_TYPES.len() as f64;
                        ACTIVITY_TYPES[(pick.floor() as usize).min(ACTIVITY_TYPES.len() - 1)]
                    };
                    let r = rng.next_f64();
                    plans.push((
                        p,
                        ty,
                        ((r * r * r * r) * 14.0).floor() as usize,
                        rng.next_f64() < 0.7,
                    ));
                }
            }

            for (pos, (p, ty, fires, photo)) in plans.iter().copied().enumerate() {
                let denom = plans.len().saturating_sub(1).max(1) as i64;
                let offset = pos as i64 * (7 * 24 * 3600 - 120) / denom;
                let at = week_start + Duration::seconds(30 + offset);
                let at_str = fmt(at);
                let uid = p.user_id();
                let log_id = q::insert_log(&conn, g, uid, period_id, ty, &at_str).unwrap();
                let mid = MESSAGE_ID_BASE + log_id as u64;
                q::insert_log_message(&conn, mid, g, ch, period_id).unwrap();
                q::set_log_message(&conn, g, period_id, ty, &at_str, ch, mid).unwrap();
                if photo {
                    let name = format!("workout_{log_id}.png");
                    let url = format!("https://cdn.discordapp.com/attachments/{ch}/{mid}/{name}");
                    let posted = fmt(at + Duration::seconds(2));
                    q::insert_log_attachment(&conn, mid, g, uid, &url, &name, &posted).unwrap();
                    photos.record(log_id, Some(p.clone()));
                }
                let others: Vec<&Persona> =
                    personas.iter().filter(|o| o.user_id() != uid).collect();
                for k in 0..fires.min(others.len()) {
                    let reactor = others[(log_id as usize + k) % others.len()];
                    let when = fmt(at + Duration::minutes(k as i64 + 1));
                    q::upsert_log_reaction(&conn, mid, reactor.user_id(), &when).unwrap();
                }
            }
            let period = Period {
                id: period_id,
                start_time: fmt(week_start),
                end_time: fmt(week_end),
            };
            archive_period(&conn, g, &period).unwrap();
        }

        let id =
            q::insert_period(&conn, g, &fmt(current), &fmt(current + Duration::weeks(1))).unwrap();
        q::set_period_season(&conn, id, szn3).unwrap();
    }

    Seeded {
        db,
        guild_id: GUILD_ID,
        channel_id: CHANNEL_ID,
        people,
        personas,
        photos,
        now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn dump(conn: &Connection) -> String {
        let mut out = String::new();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for table in tables {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY rowid"))
                .unwrap();
            let columns = stmt.column_count();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for i in 0..columns {
                    out.push_str(&format!("{:?}\x1f", row.get_ref(i).unwrap()));
                }
                out.push('\n');
            }
        }
        out
    }

    #[test]
    fn demo_season_is_deterministic_and_totals_match() {
        let (seeded, second) = (demo_season(), demo_season());
        assert_eq!(dump(&seeded.db.conn()), dump(&second.db.conn()));
        let conn = seeded.db.conn();
        let season = q::get_current_season(&conn, seeded.guild_id)
            .unwrap()
            .unwrap();
        assert_eq!(season.name, "Szn 3");
        assert_eq!(
            q::get_completed_period_count(&conn, seeded.guild_id, Some(season.id)).unwrap(),
            SEASON_WEEKS as i32
        );
        let current = q::get_current_period(&conn, seeded.guild_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            current.start_time,
            format_datetime(&(seeded.now - Duration::minutes(5)))
        );
        assert_eq!(
            current.end_time,
            format_datetime(&(seeded.now + Duration::days(7) - Duration::minutes(5)))
        );
        let stats = q::get_season_user_stats(&conn, seeded.guild_id, Some(season.id)).unwrap();
        assert_eq!(stats.len(), super::super::DEMO_PEOPLE);
        for (uid, total, met, missed, _) in stats {
            let totals: (i32, i32, i32) = conn.query_row(
                "SELECT total_count, achieved_goals, missed_goals FROM gym_user_totals WHERE guild_id = ? AND user_id = ?",
                rusqlite::params![seeded.guild_id, uid],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).unwrap();
            assert_eq!((total, met, missed), totals);
        }
        let current_logs: i32 = conn
            .query_row(
                "SELECT COUNT(*) FROM gym_logs WHERE period_id = ?",
                [current.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(current_logs, 0);
    }
}

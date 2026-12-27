use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use crate::Error;
use crate::core::People;
use crate::db::gym::queries;
use crate::util::time::parse_datetime;

pub const MEMBER_COLORS: [&str; 7] = [
    "#5865f2", "#eb459e", "#3ba55d", "#d4a72c", "#ed4245", "#1abc9c", "#e67e22",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Week {
    pub period_id: i64,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalOutcome {
    Met,
    Missed,
    Loa,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekResult {
    pub count: u32,
    pub outcome: GoalOutcome,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub user_id: u64,
    pub name: String,
    pub color: &'static str,
    /// One entry per season week; `None` for weeks the member wasn't registered.
    pub weeks: Vec<Option<WeekResult>>,
    /// Workouts per activity type, most first.
    pub types: Vec<(String, u32)>,
    pub met: u32,
    pub missed: u32,
    pub loa_weeks: u32,
    pub total: u32,
    /// Longest run of met goals; LOA weeks neither extend nor break it.
    pub streak: u32,
    pub best: u32,
    /// 1-based week of the member's first best week.
    pub best_week: usize,
    /// 1-based final standing.
    pub place: usize,
    pub weeks_led: usize,
}

impl Member {
    /// Share of goals met over weeks that counted (LOA weeks excluded).
    pub fn rate(&self) -> f64 {
        ratio(self.met, self.met + self.missed)
    }

    /// Exact ordering of [`Self::rate`] against another member (empty rates count as 0).
    pub(super) fn rate_cmp(&self, other: &Member) -> Ordering {
        let lhs = self.met as u64 * (other.met + other.missed).max(1) as u64;
        let rhs = other.met as u64 * (self.met + self.missed).max(1) as u64;
        lhs.cmp(&rhs)
    }

    pub fn top_type(&self) -> Option<&str> {
        self.types.first().map(|(name, _)| name.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RaceRow {
    /// Index into `Wrapped::members`.
    pub member: usize,
    /// Cumulative goals met so far.
    pub goals: u32,
    /// Cumulative LOA weeks so far.
    pub loa_weeks: u32,
    /// Cumulative workouts logged so far.
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RaceWeek {
    /// Cumulative standings after this week, leader first.
    pub rows: Vec<RaceRow>,
}

impl RaceWeek {
    pub fn leader(&self) -> usize {
        self.rows[0].member
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hyped {
    pub log_id: i64,
    pub channel_id: u64,
    pub message_id: u64,
    pub user_id: u64,
    pub activity_type: String,
    pub period_id: i64,
    pub fires: u32,
    /// The stored URL of the post's photo; it expires, so refresh it before downloading.
    pub photo_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Headline {
    pub total: u32,
    pub met: u32,
    pub missed: u32,
    pub fires: u32,
    pub photos: u32,
    /// 1-based week with the most workouts (first on ties); 0 when there are none.
    pub busiest: usize,
    pub busiest_count: u32,
    /// Workouts per activity type across everyone, most first.
    pub type_totals: Vec<(String, u32)>,
}

impl Headline {
    pub fn group_rate(&self) -> f64 {
        ratio(self.met, self.met + self.missed)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Wrapped {
    pub season_id: i64,
    pub season_name: String,
    pub weeks: Vec<Week>,
    /// Everyone with at least one weekly result in the season, by user id.
    pub members: Vec<Member>,
    /// Indices into `members`, champion first.
    pub standings: Vec<usize>,
    /// Indices into `members`: goal-hit %, then longest streak, then goals met.
    pub consistent: Vec<usize>,
    pub race: Vec<RaceWeek>,
    pub hyped: Option<Hyped>,
    pub headline: Headline,
}

impl Wrapped {
    pub fn champion(&self) -> &Member {
        &self.members[self.standings[0]]
    }

    pub fn last_place(&self) -> &Member {
        &self.members[self.standings[self.standings.len() - 1]]
    }

    pub fn most_consistent(&self) -> &Member {
        &self.members[self.consistent[0]]
    }

    pub fn ranked(&self) -> impl Iterator<Item = &Member> {
        self.standings.iter().map(|&i| &self.members[i])
    }

    pub fn member(&self, user_id: u64) -> Option<&Member> {
        self.members.iter().find(|m| m.user_id == user_id)
    }

    pub fn week_index(&self, period_id: i64) -> Option<usize> {
        self.weeks.iter().position(|w| w.period_id == period_id)
    }

    /// Loads the recap for a closed (or closing) season from its completed weeks.
    /// Returns `None` when the season has no completed weeks or no results.
    pub fn load(conn: &Connection, season_id: i64, people: &People) -> Result<Option<Self>, Error> {
        let season: Option<(String, u64)> = conn
            .query_row(
                "SELECT name, guild_id FROM gym_seasons WHERE id = ?",
                [season_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((season_name, guild_id)) = season else {
            return Ok(None);
        };

        let weeks = season_weeks(conn, guild_id, season_id)?;
        if weeks.is_empty() {
            return Ok(None);
        }

        let mut results: BTreeMap<u64, Vec<Option<WeekResult>>> = BTreeMap::new();
        for (wi, week) in weeks.iter().enumerate() {
            for (user_id, count, met, loa) in queries::get_period_results(conn, week.period_id)? {
                let outcome = if loa {
                    GoalOutcome::Loa
                } else if met {
                    GoalOutcome::Met
                } else {
                    GoalOutcome::Missed
                };
                results
                    .entry(user_id)
                    .or_insert_with(|| vec![None; weeks.len()])[wi] = Some(WeekResult {
                    count: count.max(0) as u32,
                    outcome,
                });
            }
        }
        if results.is_empty() {
            return Ok(None);
        }

        let mut types = queries::get_season_type_stats(conn, guild_id, Some(season_id))?;
        let mut members: Vec<Member> = results
            .into_iter()
            .enumerate()
            .map(|(i, (user_id, weeks))| {
                let types = sorted_counts(
                    types
                        .remove(&user_id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(name, count)| (name, count.max(0) as u32))
                        .collect(),
                );
                member(
                    user_id,
                    people.name(user_id),
                    MEMBER_COLORS[i % MEMBER_COLORS.len()],
                    weeks,
                    types,
                )
            })
            .collect();

        let mut standings: Vec<usize> = (0..members.len()).collect();
        standings.sort_by(|&a, &b| compare_members(&members[a], &members[b]));
        for (place, &i) in standings.iter().enumerate() {
            members[i].place = place + 1;
        }

        let mut consistent: Vec<usize> = (0..members.len()).collect();
        consistent.sort_by(|&a, &b| {
            let (a, b) = (&members[a], &members[b]);
            b.rate_cmp(a)
                .then(b.streak.cmp(&a.streak))
                .then(b.met.cmp(&a.met))
        });

        let race = race(&members, weeks.len());
        for week in &race {
            members[week.leader()].weeks_led += 1;
        }

        let headline = headline(conn, season_id, &members, weeks.len())?;
        let hyped = most_hyped(conn, season_id)?;

        Ok(Some(Wrapped {
            season_id,
            season_name,
            weeks,
            members,
            standings,
            consistent,
            race,
            hyped,
            headline,
        }))
    }
}

/// The season's log post with the most 🔥 reactions (earliest on ties), if any got one.
pub fn most_hyped(conn: &Connection, season_id: i64) -> Result<Option<Hyped>, Error> {
    let hyped = conn
        .query_row(r#"SELECT l.id, lm.channel_id, lm.message_id, l.user_id, l.activity_type, lm.period_id, (SELECT COUNT(*) FROM gym_log_reactions r WHERE r.message_id = lm.message_id) AS fires, (SELECT a.url FROM gym_log_attachments a WHERE a.message_id = lm.message_id ORDER BY a.id LIMIT 1) FROM gym_log_messages lm JOIN gym_periods p ON p.id = lm.period_id JOIN gym_logs l ON l.id = (SELECT MIN(id) FROM gym_logs WHERE message_id = lm.message_id) WHERE p.season_id = ? AND p.is_current = 0 AND fires > 0 ORDER BY fires DESC, l.id ASC LIMIT 1"#,
            [season_id],
            |row| {
                Ok(Hyped {
                    log_id: row.get(0)?,
                    channel_id: row.get(1)?,
                    message_id: row.get(2)?,
                    user_id: row.get(3)?,
                    activity_type: row.get(4)?,
                    period_id: row.get(5)?,
                    fires: row.get(6)?,
                    photo_url: row.get(7)?,
                })
            },
        )
        .optional()?;
    Ok(hyped)
}

/// Everyone with a weekly result in the season's completed weeks, by user id.
pub fn participants(conn: &Connection, guild_id: u64, season_id: i64) -> Result<Vec<u64>, Error> {
    let mut users: Vec<u64> = queries::get_season_user_stats(conn, guild_id, Some(season_id))?
        .into_iter()
        .map(|row| row.0)
        .collect();
    users.sort_unstable();
    Ok(users)
}

/// The season's completed weeks, oldest first.
pub fn season_weeks(conn: &Connection, guild_id: u64, season_id: i64) -> Result<Vec<Week>, Error> {
    let mut stmt = conn.prepare(
        "SELECT id, start_time, end_time FROM gym_periods WHERE guild_id = ? AND season_id = ? AND is_current = 0 ORDER BY start_time, id",
    )?;
    let rows = stmt
        .query_map(params![guild_id, season_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(period_id, start, end)| {
            Ok(Week {
                period_id,
                start: parse_datetime(&start)?,
                end: parse_datetime(&end)?,
            })
        })
        .collect()
}

fn member(
    user_id: u64,
    name: String,
    color: &'static str,
    weeks: Vec<Option<WeekResult>>,
    types: Vec<(String, u32)>,
) -> Member {
    let (mut met, mut missed, mut loa_weeks, mut total) = (0, 0, 0, 0);
    let (mut streak, mut current) = (0, 0);
    let (mut best, mut best_week) = (0, 0);
    for (i, week) in weeks.iter().enumerate() {
        let Some(week) = week else { continue };
        total += week.count;
        if best_week == 0 || week.count > best {
            best = week.count;
            best_week = i + 1;
        }
        match week.outcome {
            GoalOutcome::Loa => loa_weeks += 1,
            GoalOutcome::Met => {
                met += 1;
                current += 1;
                streak = streak.max(current);
            }
            GoalOutcome::Missed => {
                missed += 1;
                current = 0;
            }
        }
    }
    Member {
        user_id,
        name,
        color,
        weeks,
        types,
        met,
        missed,
        loa_weeks,
        total,
        streak,
        best,
        best_week,
        place: 0,
        weeks_led: 0,
    }
}

/// Totals that rank members, for the whole season or up to a week of the race.
#[derive(Clone, Copy, Default)]
struct Totals {
    goals: u32,
    loa_weeks: u32,
    workouts: u32,
}

/// One member's place in the standings order.
struct Rank<'a> {
    totals: Totals,
    name: &'a str,
    user_id: u64,
}

impl<'a> Rank<'a> {
    fn of(member: &'a Member, totals: Totals) -> Self {
        Self {
            totals,
            name: &member.name,
            user_id: member.user_id,
        }
    }
}

fn race(members: &[Member], week_count: usize) -> Vec<RaceWeek> {
    let mut cumulative = vec![Totals::default(); members.len()];
    (0..week_count)
        .map(|wi| {
            for (m, acc) in members.iter().zip(cumulative.iter_mut()) {
                if let Some(week) = m.weeks[wi] {
                    match week.outcome {
                        GoalOutcome::Met => acc.goals += 1,
                        GoalOutcome::Loa => acc.loa_weeks += 1,
                        GoalOutcome::Missed => {}
                    }
                    acc.workouts += week.count;
                }
            }
            let mut rows: Vec<RaceRow> = cumulative
                .iter()
                .enumerate()
                .map(|(member, totals)| RaceRow {
                    member,
                    goals: totals.goals,
                    loa_weeks: totals.loa_weeks,
                    total: totals.workouts,
                })
                .collect();
            rows.sort_by(|a, b| {
                compare_rank(
                    Rank::of(&members[a.member], cumulative[a.member]),
                    Rank::of(&members[b.member], cumulative[b.member]),
                )
            });
            RaceWeek { rows }
        })
        .collect()
}

/// Standings order: goals met, then fewer LOA weeks, then more workouts, then name.
fn compare_members(a: &Member, b: &Member) -> Ordering {
    let totals = |m: &Member| Totals {
        goals: m.met,
        loa_weeks: m.loa_weeks,
        workouts: m.total,
    };
    compare_rank(Rank::of(a, totals(a)), Rank::of(b, totals(b)))
}

fn compare_rank(a: Rank, b: Rank) -> Ordering {
    b.totals
        .goals
        .cmp(&a.totals.goals)
        .then(a.totals.loa_weeks.cmp(&b.totals.loa_weeks))
        .then(b.totals.workouts.cmp(&a.totals.workouts))
        .then_with(|| a.name.cmp(b.name))
        .then(a.user_id.cmp(&b.user_id))
}

fn headline(
    conn: &Connection,
    season_id: i64,
    members: &[Member],
    week_count: usize,
) -> Result<Headline, Error> {
    let mut week_totals = vec![0u32; week_count];
    let mut type_totals: HashMap<String, u32> = HashMap::new();
    for m in members {
        for (wi, week) in m.weeks.iter().enumerate() {
            if let Some(week) = week {
                week_totals[wi] += week.count;
            }
        }
        for (name, count) in &m.types {
            *type_totals.entry(name.clone()).or_default() += count;
        }
    }
    let busiest_count = week_totals.iter().copied().max().unwrap_or(0);
    let busiest = week_totals
        .iter()
        .position(|&c| c == busiest_count)
        .map_or(0, |i| i + 1);

    let (fires, photos) = conn.query_row(
        r#"SELECT (SELECT COUNT(*) FROM gym_log_reactions r JOIN gym_log_messages lm ON lm.message_id = r.message_id JOIN gym_periods p ON p.id = lm.period_id WHERE p.season_id = ?1 AND p.is_current = 0), (SELECT COUNT(*) FROM gym_log_attachments a JOIN gym_log_messages lm ON lm.message_id = a.message_id JOIN gym_periods p ON p.id = lm.period_id WHERE p.season_id = ?1 AND p.is_current = 0)"#,
        params![season_id],
        |row| Ok((row.get::<_, u32>(0)?, row.get::<_, u32>(1)?)),
    )?;

    Ok(Headline {
        total: members.iter().map(|m| m.total).sum(),
        met: members.iter().map(|m| m.met).sum(),
        missed: members.iter().map(|m| m.missed).sum(),
        fires,
        photos,
        busiest,
        busiest_count,
        type_totals: sorted_counts(type_totals),
    })
}

fn sorted_counts(counts: HashMap<String, u32>) -> Vec<(String, u32)> {
    let mut counts: Vec<(String, u32)> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    counts
}

fn ratio(part: u32, whole: u32) -> f64 {
    part as f64 / whole.max(1) as f64
}

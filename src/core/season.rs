use chrono::{DateTime, Utc};
use rusqlite::Connection;

use crate::Error;
use crate::core::rollover::{self, NextPeriod};
use crate::core::wrapped::Wrapped;
use crate::core::wrapped::stats::{Week, season_weeks};
use crate::core::{People, Post};
use crate::db::Database;
use crate::db::gym::models::{GuildConfig, Period, Season};
use crate::db::gym::queries;
use crate::util::time::{format_datetime, parse_datetime, short_date};

/// What follows the closing season.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// `/gym season end`: no season until `/gym season new`.
    OffSeason,
    /// `/gym season new`: the next season starts right away.
    NextSeason,
}

/// What to do with the current week when closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurrentWeek {
    /// Leave it for after the close: off-season, or the new season.
    Exclude,
    /// Count it in the ending season, closing it now if it is still running.
    Include,
}

impl CurrentWeek {
    fn includes(self) -> bool {
        self == Self::Include
    }
}

impl From<bool> for CurrentWeek {
    fn from(include: bool) -> Self {
        if include {
            Self::Include
        } else {
            Self::Exclude
        }
    }
}

/// What a season command will do, decided by [`prepare`].
pub enum Target {
    /// Before any season: label past history Szn 1 and open Szn 2.
    LabelHistory,
    /// While off-season: open the next season with no season to close.
    OpenFromOffSeason,
    /// Close this active season, then either go off-season or open the next one.
    Close { season: Season, after: After },
}

/// A season about to close, checked by [`prepare`].
pub struct Closing {
    pub config: GuildConfig,
    pub current_week: CurrentWeek,
    pub target: Target,
    /// The current week, if tracking has started.
    pub period: Option<Period>,
}

/// Within this long of the current week's natural end, an early rollover uses that end as
/// its moment, so the next week isn't a sliver the background task immediately rolls over.
const BOUNDARY_GRACE: chrono::TimeDelta = chrono::TimeDelta::minutes(5);

impl Closing {
    fn period_end(&self) -> Option<DateTime<Utc>> {
        self.period
            .as_ref()
            .and_then(|p| parse_datetime(&p.end_time).ok())
    }

    fn closes_a_season(&self) -> bool {
        matches!(self.target, Target::Close { .. })
    }

    /// Whether the current week is closed before its natural end and counted in the closing season.
    pub fn closes_early(&self, now: DateTime<Utc>) -> bool {
        self.current_week.includes()
            && self.closes_a_season()
            && self
                .period_end()
                .is_some_and(|end| end - now > BOUNDARY_GRACE)
    }

    /// Whether [`final_week`] rolls the current week over: it is counted now, or it has ended
    /// and must be archived into the closing season before the season closes.
    pub fn needs_rollover(&self, now: DateTime<Utc>) -> bool {
        self.closes_a_season()
            && self.period.is_some()
            && (self.current_week.includes() || self.period_end().is_some_and(|end| now >= end))
    }
}

/// What a season command did; a closed season's reply waits for its wrapped.
pub enum Closed {
    /// No season closed: Szn 1 was labeled or a season opened from off-season.
    Opened(String),
    Ended(Ended),
}

impl Closed {
    /// The closed season, whose wrapped may follow the reply.
    pub fn season_id(&self) -> Option<i64> {
        match self {
            Self::Opened(_) => None,
            Self::Ended(ended) => Some(ended.season_id),
        }
    }
}

/// `/gym season end` and `/gym season new`, step 1: checks there is something to close.
pub fn prepare(
    conn: &Connection,
    guild_id: u64,
    after: After,
    current_week: CurrentWeek,
) -> Result<Closing, Error> {
    let config = queries::get_guild_config(conn, guild_id)?.ok_or("Gym tracker not set up.")?;
    let season = queries::get_current_season(conn, guild_id)?;
    let target = match (after, season) {
        (After::OffSeason, None) => return Err(text::NO_ACTIVE_SEASON.into()),
        (After::OffSeason, Some(season)) | (After::NextSeason, Some(season)) => {
            Target::Close { season, after }
        }
        (After::NextSeason, None) if queries::count_seasons(conn, guild_id)? == 0 => {
            Target::LabelHistory
        }
        (After::NextSeason, None) => Target::OpenFromOffSeason,
    };
    let period = if config.started {
        queries::get_current_period(conn, guild_id)?
    } else {
        None
    };
    Ok(Closing {
        config,
        current_week,
        target,
        period,
    })
}

/// Step 2: before the season closes, rolls over the current week if it is counted now or
/// already overdue, so its results land in the closing season. Returns the week's summary posts.
pub fn final_week(
    db: &Database,
    closing: &Closing,
    people: &People,
    now: DateTime<Utc>,
) -> Result<Vec<Post>, Error> {
    if !closing.closes_a_season() {
        return Ok(Vec::new());
    }
    let (Some(period), Some(end)) = (&closing.period, closing.period_end()) else {
        return Ok(Vec::new());
    };
    if !closing.current_week.includes() {
        if now < end {
            return Ok(Vec::new());
        }
        // Overdue and not counted early: archive it as a normal week so the closing season
        // keeps it; the next week starts at its end, which becomes the season boundary.
        return rollover::rollover_period(
            db,
            &closing.config,
            period,
            people,
            now,
            NextPeriod::default(),
        );
    }
    let at = if now < end && end - now > BOUNDARY_GRACE {
        now
    } else {
        end
    };
    let early = (at < end).then(|| Period {
        end_time: format_datetime(&at),
        ..period.clone()
    });
    if let Some(early) = &early {
        queries::update_period_end(&db.conn(), early.id, &early.end_time)?;
    }
    let next = NextPeriod {
        start: if now < end {
            rollover::PeriodStart::At(at)
        } else {
            rollover::PeriodStart::Natural
        },
        season: rollover::SeasonAssignment::Unassigned,
    };
    let roll_at = if now >= end { now } else { at };
    rollover::rollover_period(
        db,
        &closing.config,
        early.as_ref().unwrap_or(period),
        people,
        roll_at,
        next,
    )
}

/// The wording of season command replies.
pub mod text {
    pub const LABELED_HISTORY: &str = "All past history labeled **Szn 1**. **Szn 2** is now active — new weeks will count toward it.";
    pub const NO_ACTIVE_SEASON: &str = "No active season to end.";
    pub const NO_WEEKS: &str = " It had no completed weeks.";
    pub const SUMMARY_BELOW: &str = "its summary is posted below.";
    pub const NOT_PART_OF_IT: &str = "isn't part of it.";
    pub const WRAPPED_BELOW: &str = "\nHere's the wrapped 👇";

    pub fn active(season: &str) -> String {
        format!("**{season}** is now active.")
    }
    pub fn active_with_current_week(season: &str) -> String {
        format!("**{season}** is now active — the current week counts toward it.")
    }
    pub fn ended(season: &str) -> String {
        format!("**{season}** has ended.")
    }
    pub fn last_week(span: &str) -> String {
        format!(" Its last week was {span}.")
    }
    pub fn last_week_closed_early(span: &str) -> String {
        format!(" Its last week was {span}, closed early; ")
    }
    pub fn last_week_then(span: &str, current_start: &str) -> String {
        format!(" Its last week was {span}; the week that started {current_start} ")
    }
    pub fn counts_toward(season: &str) -> String {
        format!("counts toward **{season}**, which is now active.")
    }
    pub fn summary_in(channel_id: u64) -> String {
        format!("its summary is posted in <#{channel_id}>.")
    }
    pub fn summary_and_wrapped_in(channel_id: u64) -> String {
        format!("its summary and the wrapped are posted in <#{channel_id}>.")
    }
    pub fn wrapped_in(channel_id: u64) -> String {
        format!("\nThe wrapped is posted in <#{channel_id}>.")
    }
}

fn span(week: &Week) -> String {
    format!("{} – {}", short_date(&week.start), short_date(&week.end))
}

/// Where the season's posts go, seen from the channel the command ran in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplyPlace {
    Here,
    Channel(u64),
}

/// How the closing season's last week ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LastWeek {
    OnSchedule,
    /// Rolled over early by the close and counted in the season.
    ClosedEarly,
}

/// A closed season, for the reply once its wrapped is loaded.
pub struct Ended {
    season_id: i64,
    season_name: String,
    last: Option<Week>,
    last_week: LastWeek,
    next: Option<String>,
    current_start: Option<DateTime<Utc>>,
    place: ReplyPlace,
}

impl Ended {
    fn reply(&self, wrapped: Option<&Wrapped>) -> String {
        let active = self
            .next
            .as_deref()
            .map_or_else(String::new, |name| format!(" {}", text::active(name)));
        let early = self.last_week == LastWeek::ClosedEarly;
        let suffix = match (&self.last, self.current_start) {
            (None, _) => format!("{}{active}", text::NO_WEEKS),
            (Some(last), _) if early => {
                let posted = match (self.place, wrapped) {
                    (ReplyPlace::Here, _) => text::SUMMARY_BELOW.to_string(),
                    (ReplyPlace::Channel(id), Some(_)) => text::summary_and_wrapped_in(id),
                    (ReplyPlace::Channel(id), None) => text::summary_in(id),
                };
                format!(
                    "{}{posted}{active}",
                    text::last_week_closed_early(&span(last))
                )
            }
            (Some(last), Some(start)) => {
                let detail = match &self.next {
                    Some(name) => text::counts_toward(name),
                    None => text::NOT_PART_OF_IT.to_string(),
                };
                let then = text::last_week_then(&span(last), &short_date(&start));
                format!("{then}{detail}")
            }
            (Some(last), None) => format!("{}{active}", text::last_week(&span(last))),
        };
        let mut reply = format!("{}{suffix}", text::ended(&self.season_name));
        if wrapped.is_some() {
            match self.place {
                ReplyPlace::Here => reply.push_str(text::WRAPPED_BELOW),
                ReplyPlace::Channel(_) if early => {}
                ReplyPlace::Channel(id) => reply.push_str(&text::wrapped_in(id)),
            }
        }
        reply
    }
}

/// Step 3: closes the season at the start of the current week (or now, if it was rolled over
/// or tracking hasn't started), moves the current week out of it, and opens the next season.
pub fn close(
    conn: &Connection,
    user_id: u64,
    closing: &Closing,
    command_channel_id: u64,
    now: DateTime<Utc>,
) -> Result<Closed, Error> {
    let guild_id = closing.config.guild_id;
    let current = closing
        .config
        .started
        .then(|| queries::get_current_period(conn, guild_id))
        .transpose()?
        .flatten();
    let current_start = current
        .as_ref()
        .map(|p| parse_datetime(&p.start_time))
        .transpose()?;
    let boundary = format_datetime(&current_start.unwrap_or(now));

    match &closing.target {
        Target::LabelHistory => {
            let now_str = format_datetime(&now);
            let szn1_id = queries::insert_season(conn, guild_id, "Szn 1", &now_str)?;
            queries::tag_unassigned_periods(conn, guild_id, szn1_id)?;
            queries::close_current_season(conn, guild_id, &now_str)?;
            let szn2_id = queries::insert_season(conn, guild_id, "Szn 2", &now_str)?;
            if let Some(period) = &current {
                queries::set_period_season(conn, period.id, szn2_id)?;
            }
            tracing::info!(
                "guild={guild_id} user={user_id} cmd=season_new szn1_id={szn1_id} szn2_id={szn2_id}"
            );
            Ok(Closed::Opened(text::LABELED_HISTORY.to_string()))
        }
        Target::OpenFromOffSeason => {
            let name = format!("Szn {}", queries::count_seasons(conn, guild_id)? + 1);
            let id = queries::insert_season(conn, guild_id, &name, &boundary)?;
            if let Some(period) = &current {
                queries::set_period_season(conn, period.id, id)?;
            }
            tracing::info!("guild={guild_id} user={user_id} cmd=season_new new_season={name}");
            Ok(Closed::Opened(match current_start {
                Some(_) => text::active_with_current_week(&name),
                None => text::active(&name),
            }))
        }
        Target::Close { season, after } => {
            queries::close_current_season(conn, guild_id, &boundary)?;
            let next = match after {
                After::OffSeason => {
                    if let Some(period) = &current {
                        queries::clear_period_season(conn, period.id)?;
                    }
                    None
                }
                After::NextSeason => {
                    let name = format!("Szn {}", queries::count_seasons(conn, guild_id)? + 1);
                    let id = queries::insert_season(conn, guild_id, &name, &boundary)?;
                    if let Some(period) = &current {
                        queries::set_period_season(conn, period.id, id)?;
                    }
                    Some(name)
                }
            };
            tracing::info!(
                "guild={guild_id} user={user_id} cmd=season_close season={} include_current_week={} next={next:?}",
                season.name,
                closing.current_week.includes()
            );
            Ok(Closed::Ended(Ended {
                season_id: season.id,
                season_name: season.name.clone(),
                last: season_weeks(conn, guild_id, season.id)?.pop(),
                last_week: if closing.closes_early(now) {
                    LastWeek::ClosedEarly
                } else {
                    LastWeek::OnSchedule
                },
                next,
                current_start,
                place: if command_channel_id == closing.config.channel_id {
                    ReplyPlace::Here
                } else {
                    ReplyPlace::Channel(closing.config.channel_id)
                },
            }))
        }
    }
}

/// The reply and the closed season's wrapped stats, ready to render.
pub struct Recap {
    reply: String,
    wrapped: Option<Wrapped>,
}

/// Step 4: loads the closed season's wrapped when it has completed weeks, and words the reply.
pub fn recap(conn: &Connection, closed: Closed, people: &People) -> Result<Recap, Error> {
    Ok(match closed {
        Closed::Opened(reply) => Recap {
            reply,
            wrapped: None,
        },
        Closed::Ended(ended) => {
            let wrapped = Wrapped::load(conn, ended.season_id, people)?;
            Recap {
                reply: ended.reply(wrapped.as_ref()),
                wrapped,
            }
        }
    })
}

impl Recap {
    /// The season's most hyped workout, if any post got a 🔥.
    pub fn hyped(&self) -> Option<&crate::core::wrapped::Hyped> {
        self.wrapped.as_ref().and_then(|w| w.hyped.as_ref())
    }

    /// The command reply and the wrapped.
    pub fn into_parts(self) -> (String, Option<Wrapped>) {
        (self.reply, self.wrapped)
    }
}

/// `/gym season list`.
pub fn list(conn: &Connection, guild_id: u64) -> Result<String, Error> {
    if queries::get_guild_config(conn, guild_id)?.is_none() {
        return Err("Gym tracker not set up.".into());
    }

    let seasons = queries::get_all_seasons(conn, guild_id)?;
    if seasons.is_empty() {
        return Ok(
            "No seasons yet. Use `/gym season new` to label your history and start a new season."
                .to_string(),
        );
    }

    let lines: Vec<String> = seasons
        .iter()
        .map(|s| {
            let start = &s.start_time[..10];
            let end = s.end_time.as_deref().map(|e| &e[..10]).unwrap_or("now");
            let status = if s.is_current { " *(current)*" } else { "" };
            format!("• **{}** — {} to {}{}", s.name, start, end, status)
        })
        .collect();
    Ok(lines.join("\n"))
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use super::*;
    use crate::db::testing::{self, CHANNEL, GUILD, WEEK};
    use crate::sim::seed::{Seeded, demo_season};

    const WEEK_START: &str = "2026-12-20T12:00:00+00:00";
    const NEXT_WEEK_START: &str = "2026-12-27T12:00:00+00:00";
    const OVERDUE: &str = "2026-12-27T12:00:30+00:00";
    const JUST_BEFORE_END: &str = "2026-12-27T11:59:00+00:00";

    fn at(text: &str) -> DateTime<Utc> {
        parse_datetime(text).unwrap()
    }
    fn season(conn: &Connection, guild: u64, name: &str) -> Season {
        queries::get_all_seasons(conn, guild)
            .unwrap()
            .into_iter()
            .find(|s| s.name == name)
            .unwrap()
    }
    fn period_end_time(conn: &Connection, id: i64) -> String {
        conn.query_row("SELECT end_time FROM gym_periods WHERE id=?", [id], |r| {
            r.get(0)
        })
        .unwrap()
    }
    fn current(conn: &Connection, guild: u64) -> Period {
        queries::get_current_period(conn, guild).unwrap().unwrap()
    }
    fn period_season(conn: &Connection) -> Option<i64> {
        conn.query_row(
            "SELECT season_id FROM gym_periods WHERE is_current=1",
            [],
            |r| r.get(0),
        )
        .unwrap()
    }

    struct Run {
        reply: String,
        rollover: Vec<Post>,
        old_period: i64,
        needs: bool,
        early: bool,
    }

    fn close_demo(
        after: After,
        current_week: CurrentWeek,
        when: Option<&str>,
        elsewhere: bool,
    ) -> (Seeded, Run, DateTime<Utc>) {
        let seeded = demo_season();
        let now = when.map_or(seeded.now, at);
        let closing = prepare(&seeded.db.conn(), seeded.guild_id, after, current_week).unwrap();
        let (needs, early) = (closing.needs_rollover(now), closing.closes_early(now));
        let old_period = closing.period.as_ref().unwrap().id;
        let rollover = final_week(&seeded.db, &closing, &seeded.people, now).unwrap();
        let command_channel = if elsewhere {
            seeded.channel_id + 1
        } else {
            seeded.channel_id
        };
        let reply = {
            let conn = seeded.db.conn();
            let closed = close(&conn, 1, &closing, command_channel, now).unwrap();
            recap(&conn, closed, &seeded.people).unwrap().into_parts().0
        };
        let run = Run {
            reply,
            rollover,
            old_period,
            needs,
            early,
        };
        (seeded, run, now)
    }

    /// One close: the command and when it runs, and what it is expected to do.
    struct Case {
        after: After,
        current_week: CurrentWeek,
        when: Option<&'static str>,
        /// Closes the current week before its end.
        early: bool,
        /// Rolls the current week over into the closing season.
        needs: bool,
        /// Run from a channel other than the gym channel.
        elsewhere: bool,
    }

    #[test]
    fn season_close_cases() {
        use After::NextSeason;
        use CurrentWeek::Include;
        const END: Case = Case {
            after: After::OffSeason,
            current_week: CurrentWeek::Exclude,
            when: None,
            early: false,
            needs: false,
            elsewhere: false,
        };
        const INCLUDE: Case = Case {
            current_week: Include,
            early: true,
            needs: true,
            ..END
        };
        const OVERDUE_END: Case = Case {
            when: Some(OVERDUE),
            needs: true,
            ..END
        };
        let cases = [
            END,
            Case {
                after: NextSeason,
                ..END
            },
            INCLUDE,
            Case {
                after: NextSeason,
                ..INCLUDE
            },
            OVERDUE_END,
            Case {
                after: NextSeason,
                ..OVERDUE_END
            },
            Case {
                after: NextSeason,
                current_week: Include,
                ..OVERDUE_END
            },
            Case {
                current_week: Include,
                when: Some(JUST_BEFORE_END),
                ..OVERDUE_END
            },
            Case {
                elsewhere: true,
                ..INCLUDE
            },
            Case {
                after: NextSeason,
                elsewhere: true,
                ..END
            },
        ];
        for Case {
            after,
            current_week,
            when,
            early,
            needs,
            elsewhere,
        } in cases
        {
            let next = (after == After::NextSeason).then_some("Szn 4");
            let (s, run, now) = close_demo(after, current_week, when, elsewhere);
            assert_eq!(
                (run.early, run.needs, run.rollover.len()),
                (early, needs, if needs { 2 } else { 0 })
            );
            let reply = &run.reply;
            if elsewhere {
                let channel = s.channel_id;
                assert_eq!(
                    reply.contains(&text::summary_and_wrapped_in(channel)),
                    early
                );
                assert_eq!(reply.contains(&text::wrapped_in(channel)), !early);
                assert!(
                    !reply.contains(text::SUMMARY_BELOW) && !reply.contains(text::WRAPPED_BELOW)
                );
            } else {
                assert!(reply.ends_with(text::WRAPPED_BELOW));
                assert_eq!(reply.contains(text::SUMMARY_BELOW), early);
            }
            let conn = s.db.conn();
            let szn3 = season(&conn, s.guild_id, "Szn 3");
            let natural_end = if needs { NEXT_WEEK_START } else { WEEK_START };
            let stamp = if early {
                format_datetime(&now)
            } else {
                natural_end.into()
            };
            assert_eq!(szn3.end_time.as_deref(), Some(stamp.as_str()));
            let expected_weeks = if needs { 18 } else { 17 };
            let weeks =
                queries::get_completed_period_count(&conn, s.guild_id, Some(szn3.id)).unwrap();
            assert_eq!(weeks, expected_weeks);
            let cur = current(&conn, s.guild_id);
            assert_eq!(cur.start_time, stamp);
            if needs && !early {
                assert_eq!(cur.end_time, "2027-01-03T12:00:00+00:00");
            }
            let next_end = NEXT_WEEK_START.to_string();
            let period_end = if early { stamp.clone() } else { next_end };
            assert_eq!(period_end_time(&conn, run.old_period), period_end);
            let szn4 = queries::get_current_season(&conn, s.guild_id).unwrap();
            assert_eq!(szn4.as_ref().map(|s| s.name.as_str()), next);
            assert_eq!(period_season(&conn), szn4.map(|s| s.id));
        }
    }

    #[test]
    fn first_season_new_labels_history_szn1_and_opens_szn2() {
        let (db, _) = testing::configured_guild(&[(10, 3)]);
        let conn = db.conn();
        let closing = prepare(&conn, GUILD, After::NextSeason, CurrentWeek::Exclude).unwrap();
        let closed = close(&conn, 10, &closing, CHANNEL, at(WEEK.0)).unwrap();
        let (reply, wrapped) = recap(&conn, closed, &People::default())
            .unwrap()
            .into_parts();
        assert_eq!(reply, text::LABELED_HISTORY);
        assert!(wrapped.is_none());
        let seasons = queries::get_all_seasons(&conn, GUILD).unwrap();
        assert_eq!(seasons.len(), 2);
        assert_eq!(seasons[0].name, "Szn 1");
        assert!(!seasons[0].is_current && seasons[0].end_time.is_some());
        assert_eq!(seasons[1].name, "Szn 2");
        assert!(seasons[1].is_current && seasons[1].end_time.is_none());
    }

    #[test]
    fn seasons_without_completed_weeks_get_no_wrapped() {
        let s = demo_season();
        let conn = s.db.conn();
        let to_szn4 = prepare(&conn, s.guild_id, After::NextSeason, CurrentWeek::Exclude).unwrap();
        close(&conn, 1, &to_szn4, s.channel_id, s.now).unwrap();
        let closing = prepare(&conn, s.guild_id, After::OffSeason, CurrentWeek::Exclude).unwrap();
        assert!(matches!(
            &closing.target,
            Target::Close { season, .. } if season.name == "Szn 4"
        ));
        let closed = close(&conn, 1, &closing, s.channel_id, s.now).unwrap();
        let (reply, wrapped) = recap(&conn, closed, &s.people).unwrap().into_parts();
        assert_eq!(reply, text::ended("Szn 4") + text::NO_WEEKS);
        assert!(wrapped.is_none());

        let db = Database::open_in_memory().unwrap();
        let now = at("2026-12-20T12:00:00+00:00");
        let conn = db.conn();
        let at = format_datetime(&now);
        queries::insert_guild_config(&conn, 1, 2).unwrap();
        queries::insert_season(&conn, 1, "Szn 1", &at).unwrap();
        queries::close_current_season(&conn, 1, &at).unwrap();
        queries::insert_season(&conn, 1, "Szn 2", &at).unwrap();
        let closing = prepare(&conn, 1, After::OffSeason, CurrentWeek::Include).unwrap();
        assert!(closing.period.is_none() && !closing.needs_rollover(now));
        let rollover = final_week(&db, &closing, &People::default(), now).unwrap();
        assert!(rollover.is_empty());
        let closed = close(&conn, 1, &closing, closing.config.channel_id, now).unwrap();
        assert_eq!(season(&conn, 1, "Szn 2").end_time, Some(at));
        assert!(queries::get_current_season(&conn, 1).unwrap().is_none());
        let (reply, wrapped) = recap(&conn, closed, &People::default())
            .unwrap()
            .into_parts();
        assert!(wrapped.is_none() && !reply.contains(text::WRAPPED_BELOW));
        let err = prepare(&conn, 1, After::OffSeason, CurrentWeek::Exclude)
            .err()
            .unwrap();
        assert_eq!(err.to_string(), text::NO_ACTIVE_SEASON);
    }
}

mod actions;
mod people;
mod photos;
mod scenarios;
pub mod seed;
pub mod testing;
mod votes;

pub use actions::Vote;
pub use people::Persona;
pub use photos::Photos;

pub const DEMO_SEED: u64 = 0x5EED_2026;
pub const DEMO_PEOPLE: usize = 7;
pub(crate) const SEASON_WEEKS: usize = if cfg!(feature = "sim-fuzz") { 2 } else { 17 };

use std::collections::HashSet;
use std::sync::Mutex;

use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};

use crate::Error;
use crate::core::log::WeeksAgo;
use crate::core::rollover::{self, NextPeriod};
use crate::core::season::{After, CurrentWeek};
use crate::core::vote::VOTE_EMOJIS;
use crate::core::{self, File, Post, reactions, season};
use crate::db::gym::models::VoteTable;
use crate::db::gym::queries as q;
use crate::tasks::gym::votes::ReactionChange;
use crate::util::time::parse_datetime;
use seed::Seeded;

#[derive(Debug, Clone, PartialEq)]
pub enum Author {
    Bot,
    User(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Command {
        user: String,
        line: String,
    },
    Post {
        id: usize,
        author: Author,
        post: Post,
    },
    Reaction {
        user: String,
        emoji: String,
        post_id: usize,
        added: bool,
    },
    Ephemeral {
        user: String,
        text: String,
    },
    Clock(DateTime<Utc>),
}

pub trait Driver {
    fn users(&self) -> Vec<String>;
    fn now(&self) -> DateTime<Utc>;
    fn history(&self) -> &[Event];
    /// Display name for a registered user id, "gym-tracker" for the sim's channel id.
    fn mention(&self, id: u64) -> Option<String>;
    /// Runs one slash command, `/react`, `/unreact` or `/time` as `user` and returns the new events.
    fn run_line(&mut self, user: &str, line: &str) -> Vec<Event>;
}

pub struct Scenario {
    pub name: &'static str,
    pub about: &'static str,
    pub build: fn() -> Sim,
}

pub fn scenarios() -> Vec<Scenario> {
    scenarios::all()
}

const CHANNEL_NAME: &str = "gym-tracker";
const MESSAGE_ID_BASE: u64 = 500_000_000_000_000_000;
const NO_RESPONSE: &str = "The application did not respond";

fn parse_args<'a>(tokens: &[&'a str]) -> (Vec<&'a str>, Vec<(&'a str, &'a str)>) {
    let (mut pos, mut opts) = (Vec::new(), Vec::new());
    let mut it = tokens.iter().copied();
    while let Some(t) = it.next() {
        match t.split_once(':') {
            Some((k, v)) if !k.is_empty() => opts.push((
                k,
                if v.is_empty() {
                    it.next().unwrap_or("")
                } else {
                    v
                },
            )),
            _ => pos.push(t),
        }
    }
    (pos, opts)
}

fn only(opts: &[(&str, &str)], allowed: &[&str]) -> Result<(), String> {
    opts.iter()
        .find(|(k, _)| !allowed.contains(k))
        .map_or(Ok(()), |(k, _)| Err(format!("Unknown option `{k}`.")))
}

fn opt<'a>(opts: &[(&str, &'a str)], key: &str) -> Option<&'a str> {
    opts.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Reaction {
    post_id: usize,
    user_id: u64,
    emoji: String,
}

pub struct Sim {
    seeded: Seeded,
    admins: Vec<u64>,
    history: Vec<Event>,
    post_count: usize,
    reactions: Mutex<HashSet<Reaction>>,
}

impl Sim {
    pub fn new(seed: u64, people_count: usize, admins: &[usize]) -> Self {
        let seeded = seed::demo_season_with(seed, people_count);
        let admins = admins
            .iter()
            .filter_map(|&i| seeded.personas.get(i).map(Persona::user_id))
            .collect();
        let now = seeded.now;
        Self {
            seeded,
            admins,
            history: vec![Event::Clock(now)],
            post_count: 0,
            reactions: Mutex::new(HashSet::new()),
        }
    }

    pub fn demo() -> Self {
        Self::new(DEMO_SEED, DEMO_PEOPLE, &[0])
    }

    pub fn cast(&self) -> &[Persona] {
        &self.seeded.personas
    }

    pub fn seeded(&self) -> &Seeded {
        &self.seeded
    }

    fn user_id(&self, name: &str) -> Option<u64> {
        let name = name.trim_start_matches('@');
        self.seeded
            .personas
            .iter()
            .find(|p| p.name().eq_ignore_ascii_case(name))
            .map(Persona::user_id)
    }

    fn message_id(post_id: usize) -> u64 {
        MESSAGE_ID_BASE + post_id as u64
    }

    fn ephemeral(&mut self, user: &str, text: impl Into<String>) {
        self.history.push(Event::Ephemeral {
            user: user.to_string(),
            text: text.into(),
        });
    }

    fn command(&mut self, user: &str, line: &str) {
        self.history.push(Event::Command {
            user: user.to_string(),
            line: line.to_string(),
        });
    }

    fn post(&mut self, post: Post) -> usize {
        self.post_count += 1;
        self.history.push(Event::Post {
            id: self.post_count,
            author: Author::Bot,
            post,
        });
        self.post_count
    }

    fn clock(&mut self, at: DateTime<Utc>) {
        if at != self.seeded.now {
            self.seeded.now = at;
            self.history.push(Event::Clock(at));
        }
    }

    fn time_command(&mut self, user: &str, arg: Option<&str>) {
        let now = self.seeded.now;
        let Some(target) = arg.and_then(|arg| parse_time(arg, now)) else {
            let usage = format!(
                "Usage: /time +7d | +3h | +30m | {}",
                now.format("%Y-%m-%dT%H:%M")
            );
            return self.ephemeral(user, usage);
        };
        if target < now {
            return self.ephemeral(user, "Time only moves forward.");
        }
        loop {
            let due = rollover::due(&self.seeded.db.conn(), target);
            let next_rollover = match due {
                Ok(due) => due
                    .into_iter()
                    .filter_map(|(c, p)| Some((parse_datetime(&p.end_time).ok()?, c, p)))
                    .min_by_key(|(end, _, _)| *end),
                Err(e) => return self.ephemeral(user, core::error_message(&e)),
            };
            let next_vote = {
                let conn = self.seeded.db.conn();
                q::get_earliest_pending_vote_end(&conn).and_then(|end| parse_datetime(&end).ok())
            }
            .filter(|at| *at <= target);
            let rollover_at = next_rollover.as_ref().map(|(at, _, _)| *at);
            let rollover_first = match (rollover_at, next_vote) {
                (Some(rollover), Some(vote)) => rollover <= vote,
                (Some(_), None) => true,
                _ => false,
            };
            if rollover_first {
                let Some((at, config, period)) = next_rollover else {
                    break;
                };
                let guild_id = config.guild_id;
                let at = at.max(self.seeded.now);
                self.clock(at);
                if let Err(e) = votes::close_disputes(self, guild_id) {
                    return self.ephemeral(user, format!("Vote close failed: {e}"));
                }
                match rollover::rollover_period(
                    &self.seeded.db,
                    &config,
                    &period,
                    &self.seeded.people,
                    at,
                    NextPeriod::default(),
                ) {
                    Ok(posts) => {
                        for post in posts {
                            self.post(post);
                        }
                    }
                    Err(e) => return self.ephemeral(user, format!("Rollover failed: {e}")),
                }
                let next_end = q::get_current_period(&self.seeded.db.conn(), guild_id)
                    .ok()
                    .flatten()
                    .and_then(|p| parse_datetime(&p.end_time).ok());
                if next_end.is_none_or(|end| end <= at) {
                    return self.ephemeral(user, "Rollover did not move time forward.");
                }
            } else if let Some(at) = next_vote {
                let at = at.max(self.seeded.now);
                self.clock(at);
                if let Err(e) = votes::close_expired(self, at) {
                    return self.ephemeral(user, format!("Vote close failed: {e}"));
                }
            } else {
                break;
            }
        }
        self.clock(target);
    }

    fn react_command(&mut self, user: &str, user_id: u64, args: &[&str], added: bool) {
        let (emoji, post_id) = match args {
            [emoji, post] => match post.trim_start_matches('#').parse::<usize>() {
                Ok(id) => (emoji.to_string(), id),
                Err(_) => return self.ephemeral(user, "Usage: /react 🔥 <post_id>"),
            },
            _ => return self.ephemeral(user, "Usage: /react 🔥 <post_id>"),
        };
        if post_id == 0 || post_id > self.post_count {
            return self.ephemeral(user, format!("No post #{post_id}."));
        }
        let key = Reaction {
            post_id,
            user_id,
            emoji: emoji.clone(),
        };
        let present = self.reactions.lock().unwrap().contains(&key);
        if present == added {
            return;
        }
        let message_id = Self::message_id(post_id);
        let recorded = {
            let conn = self.seeded.db.conn();
            if added {
                reactions::add(&conn, message_id, user_id, &emoji, self.seeded.now)
            } else {
                reactions::remove(&conn, message_id, user_id, &emoji)
            }
        };
        let recorded = match recorded {
            Ok(recorded) => recorded,
            Err(e) => return self.ephemeral(user, core::error_message(&e.into())),
        };
        let vote_emoji = VOTE_EMOJIS.contains(&emoji.as_str());
        if recorded || vote_emoji {
            if added {
                self.reactions.lock().unwrap().insert(key);
            } else {
                self.reactions.lock().unwrap().remove(&key);
            }
            self.history.push(Event::Reaction {
                user: user.to_string(),
                emoji: emoji.clone(),
                post_id,
                added,
            });
        }
        if vote_emoji {
            let change = if added {
                ReactionChange::Added
            } else {
                ReactionChange::Removed
            };
            if let Err(e) = votes::handle_reaction(self, user_id, message_id, &emoji, change) {
                self.ephemeral(user, core::error_message(&e));
            }
        }
    }

    fn parse_users(&self, opts: &[(&str, &str)]) -> Result<Vec<u64>, String> {
        ["user2", "user3"]
            .iter()
            .filter_map(|k| opt(opts, k))
            .map(|name| {
                self.user_id(name)
                    .ok_or_else(|| format!("No user named {name}."))
            })
            .collect()
    }

    fn run_gym(&mut self, user: &str, user_id: u64, args: &[&str]) -> Result<(), Error> {
        let (g, ch, now) = (
            self.seeded.guild_id,
            self.seeded.channel_id,
            self.seeded.now,
        );
        match args {
            ["log", rest @ ..] => {
                let (pos, opts) = parse_args(rest);
                only(
                    &opts,
                    &["group", "activity_type", "user2", "user3", "image"],
                )?;
                let activity = opt(&opts, "activity_type")
                    .or_else(|| pos.last().copied())
                    .ok_or("Missing activity_type.")?
                    .to_string();
                let others = self.parse_users(&opts)?;
                let mid = Self::message_id(self.post_count + 1);
                let image = opt(&opts, "image").map(|name| {
                    let filename = if name.ends_with(".png") {
                        name.to_string()
                    } else {
                        format!("{name}.png")
                    };
                    (
                        format!("https://cdn.discordapp.com/attachments/{ch}/{mid}/{filename}"),
                        filename,
                    )
                });
                let logged = {
                    let conn = self.seeded.db.conn();
                    let url = image.as_ref().map(|(url, _)| url.as_str());
                    let logged = core::log::log(&conn, g, user_id, &others, &activity, url, now)?;
                    let photo = image
                        .as_ref()
                        .map(|(url, name)| (url.as_str(), name.as_str()));
                    core::log::record_message(&conn, g, user_id, &logged, ch, mid, photo, now);
                    logged
                };
                let mut post = logged.post;
                if let (Some((_, filename)), Some(&log_id)) = (image, logged.log_ids.first()) {
                    let bytes = self.seeded.photo_for(logged.users[0], log_id);
                    post.files.push(File::link_preview(filename, bytes));
                }
                self.post(post);
            }
            ["log_past", rest @ ..] => {
                let (mut pos, opts) = parse_args(rest);
                only(
                    &opts,
                    &["group", "activity_type", "weeks_ago", "user2", "user3"],
                )?;
                let raw = opt(&opts, "weeks_ago")
                    .or_else(|| pos.pop())
                    .ok_or("Missing weeks_ago.")?;
                let invalid = "weeks_ago must be a number from 1 to 12.";
                let weeks = raw.parse::<i32>().map_err(|_| invalid.to_string())?;
                let weeks_ago = WeeksAgo::new(weeks).map_err(|e| e.to_string())?;
                let activity = opt(&opts, "activity_type")
                    .or_else(|| pos.last().copied())
                    .ok_or("Missing activity_type.")?
                    .to_string();
                let others = self.parse_users(&opts)?;
                let reply = {
                    let conn = self.seeded.db.conn();
                    core::log::log_past(&conn, g, user_id, &others, &activity, weeks_ago, now)?
                };
                self.post(Post::text(reply));
            }
            ["dispute", rest @ ..] => {
                let (pos, opts) = parse_args(rest);
                only(&opts, &[])?;
                let raw = pos.first().copied().ok_or("Missing workout.")?;
                if pos.len() > 1 {
                    return Err("Too many arguments for dispute.".into());
                }
                let post: usize = raw.parse().map_err(|_| "Pick a workout from the list.")?;
                let log_id = {
                    let conn = self.seeded.db.conn();
                    q::get_disputable_postings(&conn, g)?
                        .into_iter()
                        .find(|p| {
                            p.message
                                .is_some_and(|m| m.message_id == Self::message_id(post))
                        })
                        .map_or(-1, |p| p.log_id)
                };
                let opened = {
                    let conn = self.seeded.db.conn();
                    core::dispute::open(&conn, g, user_id, log_id, now)?
                };
                let post_id = self.post(opened.post);
                {
                    let conn = self.seeded.db.conn();
                    core::vote::record_message(
                        &conn,
                        VoteTable::Dispute,
                        opened.id,
                        Self::message_id(post_id),
                    )?;
                }
                let link = format!(
                    "https://discord.com/channels/{g}/{ch}/{}",
                    Self::message_id(post_id)
                );
                self.post(Post::text(format!("Vote posted: {link}")));
            }
            ["loa", "request", rest @ ..] => {
                let (pos, opts) = parse_args(rest);
                only(&opts, &[])?;
                let raw_weeks = pos.first().copied().ok_or("Missing weeks.")?;
                let weeks = core::loa::parse_weeks(raw_weeks)?;
                let start_date = match pos.len() {
                    1 => None,
                    2 => pos.get(1).copied(),
                    _ => return Err("Too many arguments for loa request.".into()),
                };
                let (request, draft) = {
                    let conn = self.seeded.db.conn();
                    let request = core::loa::request(&conn, g, user_id, weeks, start_date)?;
                    let draft = request.vote(weeks, now)?;
                    (request, draft)
                };
                let post_id = self.post(draft.post.clone());
                let vote_message_id = Self::message_id(post_id);
                let conn = self.seeded.db.conn();
                core::loa::open(&conn, &request, &draft, vote_message_id)?;
            }
            ["season", sub, rest @ ..] => match *sub {
                "new" | "end" => {
                    let (_, opts) = parse_args(rest);
                    only(&opts, &["include_current_week"])?;
                    let include_current_week = match opt(&opts, "include_current_week") {
                        Some(v) if v.eq_ignore_ascii_case("true") => true,
                        Some(v) if v.eq_ignore_ascii_case("false") => false,
                        Some(_) => return Err("include_current_week must be true or false.".into()),
                        None => return Err("Missing include_current_week.".into()),
                    };
                    if !self.admins.contains(&user_id) {
                        self.ephemeral(user, NO_RESPONSE);
                    } else {
                        let after = if *sub == "new" {
                            After::NextSeason
                        } else {
                            After::OffSeason
                        };
                        let closing = {
                            let conn = self.seeded.db.conn();
                            season::prepare(
                                &conn,
                                g,
                                after,
                                CurrentWeek::from(include_current_week),
                            )?
                        };
                        if closing.needs_rollover(now) {
                            votes::close_disputes(self, g)?;
                        }
                        let rollover = season::final_week(
                            &self.seeded.db,
                            &closing,
                            &self.seeded.people,
                            now,
                        )?;
                        let recap = {
                            let conn = self.seeded.db.conn();
                            let closed = season::close(
                                &conn,
                                user_id,
                                &closing,
                                self.seeded.channel_id,
                                now,
                            )?;
                            season::recap(&conn, closed, &self.seeded.people)?
                        };
                        let photo = recap
                            .hyped()
                            .and_then(|h| self.seeded.photos.get(&h.log_id));
                        let (reply, wrapped) = recap.into_parts();
                        let wrapped = wrapped
                            .map(|w| {
                                core::wrapped::wrapped_posts(
                                    &w,
                                    &self.seeded.people,
                                    photo.as_deref(),
                                )
                            })
                            .transpose()?
                            .unwrap_or_default();
                        self.post(Post::text(reply));
                        rollover.into_iter().for_each(|post| {
                            self.post(post);
                        });
                        wrapped.into_iter().for_each(|post| {
                            self.post(post);
                        });
                    }
                }
                "list" => {
                    only(&parse_args(rest).1, &[])?;
                    let reply = season::list(&self.seeded.db.conn(), g)?;
                    self.post(Post::text(reply));
                }
                _ => return Err(format!("Unknown command /gym season {sub}.").into()),
            },
            _ => return Err(format!("Unknown command /gym {}.", args.join(" ")).into()),
        }
        Ok(())
    }
}

fn parse_time(arg: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some(offset) = arg.strip_prefix('+') {
        let delta = match offset.as_bytes().last().copied()? {
            b'd' => TimeDelta::try_days(offset.strip_suffix('d')?.parse().ok()?)?,
            b'h' => TimeDelta::try_hours(offset.strip_suffix('h')?.parse().ok()?)?,
            b'm' => TimeDelta::try_minutes(offset.strip_suffix('m')?.parse().ok()?)?,
            _ => return None,
        };
        return now.checked_add_signed(delta);
    }
    ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(arg, f).ok())
        .map(|n| n.and_utc())
}

impl Driver for Sim {
    fn users(&self) -> Vec<String> {
        self.seeded
            .personas
            .iter()
            .map(|p| p.name().to_string())
            .collect()
    }

    fn now(&self) -> DateTime<Utc> {
        self.seeded.now
    }

    fn history(&self) -> &[Event] {
        &self.history
    }

    fn mention(&self, id: u64) -> Option<String> {
        if id == self.seeded.channel_id {
            return Some(CHANNEL_NAME.to_string());
        }
        self.seeded
            .people
            .contains(id)
            .then(|| self.seeded.people.name(id))
    }

    fn run_line(&mut self, user: &str, line: &str) -> Vec<Event> {
        let start = self.history.len();
        let line = line.trim();
        let tokens: Vec<&str> = line.split_whitespace().collect();
        match (self.user_id(user), tokens.split_first()) {
            (None, _) => self.ephemeral(user, format!("No user named {user}.")),
            (Some(_), Some((&"/time", args))) => self.time_command(user, args.first().copied()),
            (Some(id), Some((&"/react", args))) => self.react_command(user, id, args, true),
            (Some(id), Some((&"/unreact", args))) => self.react_command(user, id, args, false),
            (Some(id), Some((&"/gym", args))) => {
                self.command(user, line);
                if let Err(e) = self.run_gym(user, id, args) {
                    self.ephemeral(user, core::error_message(&e));
                }
            }
            (Some(_), _) => {
                self.command(user, line);
                self.ephemeral(user, format!("Unknown command: {line}"));
            }
        }
        self.history[start..].to_vec()
    }
}

mod actions;
mod people;
mod photos;
mod scenarios;
pub mod seed;
pub mod testing;

pub use people::Persona;
pub use photos::Photos;

/// Seed used by the showcase scenarios and [`Sim::demo`].
pub const DEMO_SEED: u64 = 0x5EED_2026;
/// Number of generated people used by the showcase scenarios.
pub const DEMO_PEOPLE: usize = 7;

/// Weeks in the seeded Szn 3; the fuzz build uses a shorter seed.
pub(crate) const SEASON_WEEKS: usize = if cfg!(feature = "sim-fuzz") { 2 } else { 17 };

use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};

use crate::Error;
use crate::core::log::{Photo, WeeksAgo};
use crate::core::rollover::{self, NextPeriod};
use crate::core::{self, File, Post, reactions, season};
use crate::db::gym::queries as q;
use crate::util::time::parse_datetime;
use seed::Seeded;

#[derive(Debug, Clone, PartialEq)]
/// Who produced a post.
pub enum Author {
    Bot,
    User(String),
}

#[derive(Debug, Clone, PartialEq)]
/// One thing that happens in the simulated channel.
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

/// Drives a simulated channel; the terminal player consumes its events.
pub trait Driver {
    /// Display names of the seeded people.
    fn users(&self) -> Vec<String>;
    /// The simulated clock.
    fn now(&self) -> DateTime<Utc>;
    /// Every event so far, in order.
    fn history(&self) -> &[Event];
    /// Display name for a registered user id, "gym-tracker" for the sim's channel id.
    fn mention(&self, id: u64) -> Option<String>;
    /// Runs one slash command, `/react`, `/unreact` or `/time` as `user` and returns the new events.
    fn run_line(&mut self, user: &str, line: &str) -> Vec<Event>;
}

/// A named scripted Sim run.
pub struct Scenario {
    pub name: &'static str,
    pub about: &'static str,
    pub build: fn() -> Box<dyn Driver>,
}

/// All built-in showcase scenarios.
pub fn scenarios() -> Vec<Scenario> {
    scenarios::all()
}

const CHANNEL_NAME: &str = "gym-tracker";
const MESSAGE_ID_BASE: u64 = 500_000_000_000_000_000;
const NO_RESPONSE: &str = "The application did not respond";

enum GymCommand {
    Log {
        activity: String,
        others: Vec<u64>,
        image: Option<String>,
    },
    LogPast {
        activity: String,
        others: Vec<u64>,
        weeks_ago: WeeksAgo,
    },
    SeasonNew,
    SeasonEnd,
    SeasonList,
}

#[derive(Default)]
struct Args {
    positional: Vec<String>,
    options: Vec<(String, String)>,
}

impl Args {
    fn parse(tokens: &[&str]) -> Self {
        let (mut positional, mut options) = (Vec::new(), Vec::new());
        let mut iter = tokens.iter();
        while let Some(token) = iter.next() {
            match token.split_once(':') {
                Some((key, value)) if !key.is_empty() => {
                    let value = if value.is_empty() {
                        iter.next().copied().unwrap_or_default()
                    } else {
                        value
                    };
                    options.push((key.to_string(), value.to_string()));
                }
                _ => positional.push(token.to_string()),
            }
        }
        Self {
            positional,
            options,
        }
    }

    fn only(&self, allowed: &[&str]) -> Result<(), String> {
        self.options
            .iter()
            .find(|(key, _)| !allowed.contains(&key.as_str()))
            .map_or(Ok(()), |(key, _)| Err(format!("Unknown option `{key}`.")))
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn activity(&self) -> Result<String, String> {
        self.get("activity_type")
            .map(str::to_string)
            .or_else(|| self.positional.last().cloned())
            .ok_or_else(|| "Missing activity_type.".to_string())
    }
}

#[derive(PartialEq)]
struct Reaction {
    post_id: usize,
    user: String,
    emoji: String,
}

/// Plays the bot's core logic on a seeded database with a frozen clock, as if in one Discord channel.
pub struct Sim {
    seeded: Seeded,
    admins: Vec<u64>,
    history: Vec<Event>,
    post_count: usize,
    reactions: Vec<Reaction>,
}

impl Sim {
    /// Builds a sim with `people_count` people generated from `seed`; `admins` are person indices.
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
            reactions: Vec::new(),
        }
    }

    /// Builds the default demo sim: [`DEMO_SEED`] and [`DEMO_PEOPLE`] with person 0 as admin.
    pub fn demo() -> Self {
        Self::new(DEMO_SEED, DEMO_PEOPLE, &[0])
    }

    /// The generated people in seed order.
    pub fn cast(&self) -> &[Persona] {
        &self.seeded.personas
    }

    /// Seeded database and metadata for invariant checks.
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

    fn post(&mut self, post: Post) {
        self.post_count += 1;
        self.history.push(Event::Post {
            id: self.post_count,
            author: Author::Bot,
            post,
        });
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
            let next = match due {
                Ok(due) => due
                    .into_iter()
                    .filter_map(|(c, p)| Some((parse_datetime(&p.end_time).ok()?, c, p)))
                    .min_by_key(|(end, _, _)| *end),
                Err(e) => return self.ephemeral(user, core::error_message(&e)),
            };
            let Some((at, c, period)) = next else { break };
            let at = at.max(self.seeded.now);
            self.clock(at);
            match rollover::rollover_period(
                &self.seeded.db,
                &c,
                &period,
                &self.seeded.people,
                at,
                NextPeriod::default(),
            ) {
                Ok(posts) => posts.into_iter().for_each(|p| self.post(p)),
                Err(e) => return self.ephemeral(user, format!("Rollover failed: {e}")),
            }
            let next_end = q::get_current_period(&self.seeded.db.conn(), c.guild_id)
                .ok()
                .flatten()
                .and_then(|p| parse_datetime(&p.end_time).ok());
            if next_end.is_none_or(|end| end <= at) {
                return self.ephemeral(user, "Rollover did not move time forward.");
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
            user: user.to_string(),
            emoji: emoji.clone(),
        };
        let idx = self.reactions.iter().position(|r| *r == key);
        let no_op = matches!((added, idx), (true, Some(_)) | (false, None));
        if no_op {
            return;
        }
        let recorded = {
            let conn = self.seeded.db.conn();
            let id = Self::message_id(post_id);
            if added {
                reactions::add(&conn, id, user_id, &emoji, self.seeded.now)
            } else {
                reactions::remove(&conn, id, user_id, &emoji)
            }
        };
        match recorded {
            Ok(true) => {
                if added {
                    self.reactions.push(key);
                } else if let Some(i) = idx {
                    self.reactions.remove(i);
                }
                self.history.push(Event::Reaction {
                    user: user.to_string(),
                    emoji,
                    post_id,
                    added,
                });
            }
            Ok(false) => {}
            Err(e) => self.ephemeral(user, core::error_message(&e.into())),
        }
    }

    fn parse_gym(&self, tokens: &[&str]) -> Result<GymCommand, String> {
        let users = |a: &Args| -> Result<Vec<u64>, String> {
            ["user2", "user3"]
                .iter()
                .filter_map(|k| a.get(k))
                .map(|name| {
                    self.user_id(name)
                        .ok_or_else(|| format!("No user named {name}."))
                })
                .collect()
        };
        match tokens {
            ["log", rest @ ..] => {
                let a = Args::parse(rest);
                a.only(&["group", "activity_type", "user2", "user3", "image"])?;
                Ok(GymCommand::Log {
                    activity: a.activity()?,
                    others: users(&a)?,
                    image: a.get("image").map(str::to_string),
                })
            }
            ["log_past", rest @ ..] => {
                let mut a = Args::parse(rest);
                a.only(&["group", "activity_type", "weeks_ago", "user2", "user3"])?;
                let raw = a
                    .get("weeks_ago")
                    .map(str::to_string)
                    .or_else(|| a.positional.pop())
                    .ok_or("Missing weeks_ago.")?;
                let invalid = "weeks_ago must be a number from 1 to 12.";
                let weeks = raw.parse::<i32>().map_err(|_| invalid.to_string())?;
                let weeks_ago = WeeksAgo::new(weeks).map_err(|e| e.to_string())?;
                Ok(GymCommand::LogPast {
                    activity: a.activity()?,
                    others: users(&a)?,
                    weeks_ago,
                })
            }
            ["season", sub, rest @ ..] => {
                Args::parse(rest).only(&[])?;
                match *sub {
                    "new" => Ok(GymCommand::SeasonNew),
                    "end" => Ok(GymCommand::SeasonEnd),
                    "list" => Ok(GymCommand::SeasonList),
                    _ => Err(format!("Unknown command /gym season {sub}.")),
                }
            }
            _ => Err(format!("Unknown command /gym {}.", tokens.join(" "))),
        }
    }

    fn execute_gym(&mut self, user: &str, user_id: u64, command: GymCommand) {
        if matches!(command, GymCommand::SeasonNew | GymCommand::SeasonEnd)
            && !self.admins.contains(&user_id)
        {
            return self.ephemeral(user, NO_RESPONSE);
        }
        if let Err(e) = self.run_gym(user_id, command) {
            self.ephemeral(user, core::error_message(&e));
        }
    }

    fn run_gym(&mut self, user_id: u64, command: GymCommand) -> Result<(), Error> {
        let (g, ch, now) = (
            self.seeded.guild_id,
            self.seeded.channel_id,
            self.seeded.now,
        );
        match command {
            GymCommand::LogPast {
                activity,
                others,
                weeks_ago,
            } => {
                let reply = {
                    let conn = self.seeded.db.conn();
                    core::log::log_past(&conn, g, user_id, &others, &activity, weeks_ago, now)?
                };
                self.post(Post::text(reply));
            }
            GymCommand::Log {
                activity,
                others,
                image,
            } => {
                let mid = Self::message_id(self.post_count + 1);
                let photo = image.map(|name| {
                    let filename = if name.ends_with(".png") {
                        name
                    } else {
                        format!("{name}.png")
                    };
                    (
                        format!("https://cdn.discordapp.com/attachments/{ch}/{mid}/{filename}"),
                        filename,
                    )
                });
                let pr = photo.as_ref().map(|(url, name)| Photo {
                    url,
                    filename: name,
                });
                let logged = {
                    let conn = self.seeded.db.conn();
                    let logged = core::log::log(
                        &conn,
                        g,
                        user_id,
                        &others,
                        &activity,
                        pr.as_ref().map(|p| p.url),
                        now,
                    )?;
                    core::log::record_message(
                        &conn,
                        g,
                        user_id,
                        &logged,
                        ch,
                        mid,
                        pr.as_ref(),
                        now,
                    );
                    logged
                };
                let mut post = logged.post;
                if let (Some((_, filename)), Some(&log_id)) = (photo, logged.log_ids.first()) {
                    let bytes = self.seeded.photo_for(logged.users[0], log_id);
                    post.files.push(File {
                        name: filename,
                        bytes,
                    });
                }
                self.post(post);
            }
            GymCommand::SeasonNew => {
                let reply = season::new(&self.seeded.db.conn(), g, user_id, now)?;
                self.post(Post::text(reply));
            }
            GymCommand::SeasonEnd => {
                let ending = season::prepare_end(&self.seeded.db.conn(), g)?;
                let posts = season::final_week(&self.seeded.db, &ending, &self.seeded.people, now)?;
                let reply = season::close(&self.seeded.db.conn(), user_id, &ending, now)?;
                self.post(Post::text(reply));
                for post in posts {
                    self.post(post);
                }
            }
            GymCommand::SeasonList => {
                let reply = season::list(&self.seeded.db.conn(), g)?;
                self.post(Post::text(reply));
            }
        }
        Ok(())
    }
}

fn parse_time(arg: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some(offset) = arg.strip_prefix('+') {
        let delta = if let Some(d) = offset.strip_suffix('d') {
            TimeDelta::try_days(d.parse().ok()?)
        } else if let Some(h) = offset.strip_suffix('h') {
            TimeDelta::try_hours(h.parse().ok()?)
        } else if let Some(m) = offset.strip_suffix('m') {
            TimeDelta::try_minutes(m.parse().ok()?)
        } else {
            None
        }?;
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
                match self.parse_gym(args) {
                    Err(text) => self.ephemeral(user, text),
                    Ok(command) => self.execute_gym(user, id, command),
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

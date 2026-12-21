mod actions;
mod people;
mod photos;
mod scenarios;
pub mod seed;

use chrono::{DateTime, NaiveDateTime, TimeDelta, Utc};

use crate::Error;
use crate::core::log::Photo;
use crate::core::rollover::{self, NextPeriod};
use crate::core::{self, File, Post, reactions, season};
use crate::db::gym::queries;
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
    /// Runs one typed line as `user` and returns the new events. Lines:
    /// slash commands as typed in Discord ("/gym log push", "/gym season end"),
    /// "/react 🔥 <post_id>", "/unreact 🔥 <post_id>", "/time +7d" | "/time 2026-12-20T12:00" (runs due rollovers).
    fn run_line(&mut self, user: &str, line: &str) -> Vec<Event>;
}

pub struct Scenario {
    pub name: &'static str,
    pub about: &'static str,
    pub build: fn() -> Box<dyn Driver>,
}

pub fn scenarios() -> Vec<Scenario> {
    scenarios::all()
}

const CHANNEL_NAME: &str = "gym-tracker";
const MESSAGE_ID_BASE: u64 = 500_000_000_000_000_000;
const NO_RESPONSE: &str = "The application did not respond";

enum GymCommand {
    Log {
        activity_type: String,
        others: Vec<u64>,
        image: Option<String>,
    },
    LogPast {
        activity_type: String,
        weeks_ago: i32,
        others: Vec<u64>,
    },
    SeasonNew,
    SeasonEnd,
    SeasonList,
}

struct Args {
    positional: Vec<String>,
    options: Vec<(String, String)>,
}

impl Args {
    fn parse(tokens: &[&str]) -> Self {
        let mut positional = Vec::new();
        let mut options = Vec::new();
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
        match self
            .options
            .iter()
            .find(|(key, _)| !allowed.contains(&key.as_str()))
        {
            Some((key, _)) => Err(format!("Unknown option `{}`.", key)),
            None => Ok(()),
        }
    }

    fn option(&self, key: &str) -> Option<&str> {
        self.options
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Plays the bot's core logic on a seeded database with a frozen clock, as if in one Discord channel.
pub struct Sim {
    seeded: Seeded,
    admins: Vec<u64>,
    history: Vec<Event>,
    post_count: usize,
    reactions: Vec<(usize, String, String)>,
}

impl Sim {
    /// `admins` are display names allowed to run admin-only commands.
    pub fn new(seeded: Seeded, admins: &[&str]) -> Self {
        let now = seeded.now;
        let mut sim = Self {
            seeded,
            admins: Vec::new(),
            history: vec![Event::Clock(now)],
            post_count: 0,
            reactions: Vec::new(),
        };
        sim.admins = admins.iter().filter_map(|name| sim.user_id(name)).collect();
        sim
    }

    fn registered(&self) -> Vec<u64> {
        queries::get_users(&self.seeded.db.conn(), self.seeded.guild_id).unwrap_or_default()
    }

    fn user_id(&self, name: &str) -> Option<u64> {
        let name = name.trim_start_matches('@');
        self.registered()
            .into_iter()
            .find(|id| self.seeded.people.name(*id).eq_ignore_ascii_case(name))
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

    fn reply(content: String) -> Post {
        Post {
            content,
            files: Vec::new(),
            react_with: Vec::new(),
        }
    }

    fn time_command(&mut self, user: &str, arg: Option<&str>) {
        let now = self.seeded.now;
        let target = match arg.and_then(|arg| parse_time(arg, now)) {
            Some(target) => target,
            None => {
                return self.ephemeral(
                    user,
                    format!(
                        "Usage: /time +7d | +3h | +30m | {}",
                        now.format("%Y-%m-%dT%H:%M")
                    ),
                );
            }
        };
        if target < now {
            return self.ephemeral(user, "Time only moves forward.");
        }

        loop {
            let due = {
                let conn = self.seeded.db.conn();
                rollover::due(&conn, target)
            };
            let next = match due {
                Ok(due) => due
                    .into_iter()
                    .filter_map(|(config, period)| {
                        let end = parse_datetime(&period.end_time).ok()?;
                        Some((end, config, period))
                    })
                    .min_by_key(|(end, _, _)| *end),
                Err(e) => return self.ephemeral(user, core::error_message(&e)),
            };
            let Some((at, config, period)) = next else {
                break;
            };
            let at = at.max(self.seeded.now);
            self.clock(at);
            let rolled = rollover::rollover_period(
                &self.seeded.db,
                &config,
                &period,
                &self.seeded.people,
                at,
                NextPeriod::default(),
            );
            match rolled {
                Ok(posts) => posts.into_iter().for_each(|post| self.post(post)),
                Err(e) => {
                    return self.ephemeral(user, format!("Rollover failed: {}", e));
                }
            }
        }
        self.clock(target);
    }

    fn react_command(&mut self, user: &str, user_id: u64, args: &[&str], added: bool) {
        let (emoji, post_id) = match args {
            [emoji, post_id] => match post_id.trim_start_matches('#').parse::<usize>() {
                Ok(post_id) => (emoji.to_string(), post_id),
                Err(_) => return self.ephemeral(user, "Usage: /react 🔥 <post_id>"),
            },
            _ => return self.ephemeral(user, "Usage: /react 🔥 <post_id>"),
        };
        if post_id == 0 || post_id > self.post_count {
            return self.ephemeral(user, format!("No post #{}.", post_id));
        }

        let key = (post_id, user.to_string(), emoji.clone());
        let existing = self.reactions.iter().position(|r| *r == key);
        match (added, existing) {
            (true, None) => self.reactions.push(key),
            (false, Some(idx)) => {
                self.reactions.remove(idx);
            }
            _ => return,
        }
        self.history.push(Event::Reaction {
            user: user.to_string(),
            emoji: emoji.clone(),
            post_id,
            added,
        });

        let message_id = Self::message_id(post_id);
        let recorded = {
            let conn = self.seeded.db.conn();
            if added {
                reactions::add(&conn, message_id, user_id, &emoji, self.seeded.now)
            } else {
                reactions::remove(&conn, message_id, user_id, &emoji)
            }
        };
        if let Err(e) = recorded {
            self.ephemeral(user, core::error_message(&e.into()));
        }
    }

    fn parse_gym(&self, tokens: &[&str]) -> Result<GymCommand, String> {
        let users = |args: &Args| -> Result<Vec<u64>, String> {
            ["user2", "user3"]
                .iter()
                .filter_map(|key| args.option(key))
                .map(|name| {
                    self.user_id(name)
                        .ok_or_else(|| format!("No user named {}.", name))
                })
                .collect()
        };
        match tokens {
            ["log", rest @ ..] => {
                let args = Args::parse(rest);
                args.only(&["group", "activity_type", "user2", "user3", "image"])?;
                let activity_type = args
                    .option("activity_type")
                    .map(str::to_string)
                    .or_else(|| args.positional.last().cloned())
                    .ok_or("Missing activity_type.")?;
                Ok(GymCommand::Log {
                    activity_type,
                    others: users(&args)?,
                    image: args.option("image").map(str::to_string),
                })
            }
            ["log_past", rest @ ..] => {
                let args = Args::parse(rest);
                args.only(&["group", "activity_type", "weeks_ago", "user2", "user3"])?;
                let mut positional = args.positional.clone();
                let weeks_ago = match args.option("weeks_ago") {
                    Some(weeks) => weeks.to_string(),
                    None => positional.pop().ok_or("Missing weeks_ago.")?,
                };
                let weeks_ago = weeks_ago
                    .parse::<i32>()
                    .ok()
                    .filter(|w| (1..=12).contains(w))
                    .ok_or("weeks_ago must be a number from 1 to 12.")?;
                let activity_type = args
                    .option("activity_type")
                    .map(str::to_string)
                    .or_else(|| positional.last().cloned())
                    .ok_or("Missing activity_type.")?;
                Ok(GymCommand::LogPast {
                    activity_type,
                    weeks_ago,
                    others: users(&args)?,
                })
            }
            ["season", sub, rest @ ..] => {
                Args::parse(rest).only(&[])?;
                match *sub {
                    "new" => Ok(GymCommand::SeasonNew),
                    "end" => Ok(GymCommand::SeasonEnd),
                    "list" => Ok(GymCommand::SeasonList),
                    _ => Err(format!("Unknown command /gym season {}.", sub)),
                }
            }
            _ => Err(format!("Unknown command /gym {}.", tokens.join(" "))),
        }
    }

    fn execute_gym(&mut self, user: &str, user_id: u64, command: GymCommand) {
        match command {
            GymCommand::SeasonNew | GymCommand::SeasonEnd if !self.admins.contains(&user_id) => {
                self.ephemeral(user, NO_RESPONSE);
            }
            command => {
                if let Err(e) = self.run_gym(user_id, command) {
                    self.ephemeral(user, core::error_message(&e));
                }
            }
        }
    }

    fn run_gym(&mut self, user_id: u64, command: GymCommand) -> Result<(), Error> {
        let guild_id = self.seeded.guild_id;
        let channel_id = self.seeded.channel_id;
        let now = self.seeded.now;
        match command {
            GymCommand::Log {
                activity_type,
                others,
                image,
            } => {
                let post_id = self.post_count + 1;
                let message_id = Self::message_id(post_id);
                let photo = image.map(|name| {
                    let filename = if name.ends_with(".png") {
                        name
                    } else {
                        format!("{}.png", name)
                    };
                    let url = format!(
                        "https://cdn.discordapp.com/attachments/{}/{}/{}",
                        channel_id, message_id, filename
                    );
                    (url, filename)
                });
                let photo_ref = photo
                    .as_ref()
                    .map(|(url, filename)| Photo { url, filename });

                let logged = {
                    let conn = self.seeded.db.conn();
                    let logged = core::log::log(
                        &conn,
                        guild_id,
                        user_id,
                        &others,
                        &activity_type,
                        photo_ref.as_ref().map(|p| p.url),
                        now,
                    )?;
                    core::log::record_message(
                        &conn,
                        guild_id,
                        user_id,
                        &logged,
                        channel_id,
                        message_id,
                        photo_ref.as_ref(),
                        now,
                    );
                    logged
                };

                let mut post = logged.post;
                if let (Some((_, filename)), Some(log_id)) = (photo, logged.log_ids.first()) {
                    let bytes = seed::photo_for(logged.users[0], *log_id);
                    self.seeded.photos.insert(*log_id, bytes.clone());
                    post.files.push(File {
                        name: filename,
                        bytes,
                    });
                }
                self.post(post);
            }
            GymCommand::LogPast {
                activity_type,
                weeks_ago,
                others,
            } => {
                let reply = {
                    let conn = self.seeded.db.conn();
                    core::log::log_past(
                        &conn,
                        guild_id,
                        user_id,
                        &others,
                        &activity_type,
                        weeks_ago,
                        now,
                    )?
                };
                self.post(Self::reply(reply));
            }
            GymCommand::SeasonNew => {
                let reply = {
                    let conn = self.seeded.db.conn();
                    season::new(&conn, guild_id, user_id, now)?
                };
                self.post(Self::reply(reply));
            }
            GymCommand::SeasonEnd => {
                let ending = {
                    let conn = self.seeded.db.conn();
                    season::prepare_end(&conn, guild_id)?
                };
                let posts = season::final_week(&self.seeded.db, &ending, &self.seeded.people, now)?;
                let reply = {
                    let conn = self.seeded.db.conn();
                    season::close(&conn, user_id, &ending, now)?
                };
                self.post(Self::reply(reply));
                posts.into_iter().for_each(|post| self.post(post));
            }
            GymCommand::SeasonList => {
                let reply = {
                    let conn = self.seeded.db.conn();
                    season::list(&conn, guild_id)?
                };
                self.post(Self::reply(reply));
            }
        }
        Ok(())
    }
}

fn parse_time(arg: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some(offset) = arg.strip_prefix('+') {
        let delta = if let Some(days) = offset.strip_suffix('d') {
            TimeDelta::try_days(days.parse().ok()?)
        } else if let Some(hours) = offset.strip_suffix('h') {
            TimeDelta::try_hours(hours.parse().ok()?)
        } else if let Some(minutes) = offset.strip_suffix('m') {
            TimeDelta::try_minutes(minutes.parse().ok()?)
        } else {
            None
        }?;
        return now.checked_add_signed(delta);
    }
    ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(arg, format).ok())
        .map(|naive| naive.and_utc())
}

impl Driver for Sim {
    fn users(&self) -> Vec<String> {
        self.registered()
            .into_iter()
            .map(|id| self.seeded.people.name(id))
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
        self.registered()
            .contains(&id)
            .then(|| self.seeded.people.name(id))
    }

    fn run_line(&mut self, user: &str, line: &str) -> Vec<Event> {
        let start = self.history.len();
        let line = line.trim();
        let tokens: Vec<&str> = line.split_whitespace().collect();

        match (self.user_id(user), tokens.split_first()) {
            (None, _) => self.ephemeral(user, format!("No user named {}.", user)),
            (Some(_), Some((&"/time", args))) => self.time_command(user, args.first().copied()),
            (Some(user_id), Some((&"/react", args))) => {
                self.react_command(user, user_id, args, true)
            }
            (Some(user_id), Some((&"/unreact", args))) => {
                self.react_command(user, user_id, args, false)
            }
            (Some(user_id), Some((&"/gym", args))) => {
                self.command(user, line);
                match self.parse_gym(args) {
                    Err(text) => self.ephemeral(user, text),
                    Ok(command) => self.execute_gym(user, user_id, command),
                }
            }
            (Some(_), _) => {
                self.command(user, line);
                self.ephemeral(user, format!("Unknown command: {}", line))
            }
        }

        self.history[start..].to_vec()
    }
}

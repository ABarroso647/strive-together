mod actions;
pub mod discord;
mod io;
mod people;
mod photos;
mod scenarios;
pub mod seed;
pub mod testing;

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
use crate::core::command::{self, Command, Image, Ran};
use crate::core::loa::Asked;
use crate::core::log::WeeksAgo;
use crate::core::respond::{Button, Prompt, Respond, Visibility};
use crate::core::rollover::{self, NextPeriod};
use crate::core::vote::VOTE_EMOJIS;
use crate::core::{self, File, Post, reactions};
use crate::db::gym::queries as q;
use crate::tasks::gym::votes::{self, ReactionChange};
use crate::tasks::gym::weekly_check::post_rollover;
use crate::util::time::{format_datetime, parse_datetime};
use io::{SimIo, block_on, message_id};
use seed::Seeded;

#[derive(Debug, Clone, PartialEq)]
pub enum Author {
    Bot,
    User(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `user` ran `line`; `deferred` is how the bot deferred its answer, if it did.
    Command {
        user: String,
        line: String,
        deferred: Option<Visibility>,
    },
    /// The command `user` just ran got no answer; Discord tells them the application did not
    /// respond.
    NoResponse {
        user: String,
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
    /// An ephemeral reply with buttons for `user`. A later `Prompt` with the same id replaces it
    /// (Discord edits it), and a `Click` on it removes it (Discord deletes it).
    Prompt {
        id: usize,
        user: String,
        text: String,
        buttons: Vec<Button>,
    },
    Click {
        user: String,
        prompt: usize,
        label: String,
    },
    Clock(DateTime<Utc>),
}

pub trait Driver {
    fn users(&self) -> Vec<String>;
    fn now(&self) -> DateTime<Utc>;
    fn history(&self) -> &[Event];
    /// Display name for a registered user id, "gym-tracker" for the sim's channel id.
    fn mention(&self, id: u64) -> Option<String>;
    /// Runs one slash command, `/react`, `/unreact`, `/time` or `/click <label>` as `user` and
    /// returns the new events.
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
const BOT_USER_ID: u64 = 0;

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

struct Pending {
    prompt: usize,
    at: DateTime<Utc>,
    asked: Asked,
}

fn button<'p>(prompt: &'p Prompt, label: &str) -> Option<&'p Button> {
    prompt
        .buttons
        .iter()
        .find(|b| b.label.eq_ignore_ascii_case(label.trim()))
}

pub struct Sim {
    seeded: Seeded,
    admins: Vec<u64>,
    history: Vec<Event>,
    post_count: usize,
    prompt_count: usize,
    pending: Vec<Pending>,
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
            prompt_count: 0,
            pending: Vec::new(),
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

    fn ephemeral(&mut self, user: &str, text: impl Into<String>) {
        self.history.push(Event::Ephemeral {
            user: user.to_string(),
            text: text.into(),
        });
    }

    fn finish(&mut self, out: io::Out) {
        self.post_count = out.posts;
        self.prompt_count = out.prompts;
        self.history.extend(out.events);
    }

    fn step(io: &SimIo, result: Result<(), Error>) {
        if let Err(e) = result {
            let failure = core::failure(&e);
            let _ = block_on(io.reply(failure.reply, failure.visibility));
        }
    }

    fn clock(&mut self, at: DateTime<Utc>) {
        if at == self.seeded.now {
            return;
        }
        self.seeded.now = at;
        self.history.push(Event::Clock(at));
        let (expired, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|p| {
                let timeout = TimeDelta::seconds(p.asked.prompt.timeout_secs as i64);
                p.at + timeout <= at
            });
        self.pending = waiting;
        for p in expired {
            let Prompt {
                user_id, timed_out, ..
            } = p.asked.prompt;
            self.history.push(Event::Prompt {
                id: p.prompt,
                user: self.seeded.people.name(user_id),
                text: timed_out.to_string(),
                buttons: Vec::new(),
            });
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
                let io = SimIo::new(self, user, None);
                let db = &self.seeded.db;
                let result = block_on(post_rollover(&io, &io, db, &config, |people, now| {
                    rollover::rollover_period(
                        db,
                        &config,
                        &period,
                        people,
                        now,
                        NextPeriod::default(),
                    )
                }));
                let out = io.finish();
                self.finish(out);
                if let Err(e) = result {
                    return self.ephemeral(user, format!("Rollover failed: {e}"));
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
                if let Err(e) = self.close_expired(user, at) {
                    return self.ephemeral(user, format!("Vote close failed: {e}"));
                }
            } else {
                break;
            }
        }
        self.clock(target);
    }

    fn close_expired(&mut self, user: &str, at: DateTime<Utc>) -> Result<(), Error> {
        let expired = {
            let conn = self.seeded.db.conn();
            q::get_expired_pending_votes(&conn, &format_datetime(&at))?
        };
        let io = SimIo::new(self, user, None);
        let result = expired
            .iter()
            .try_for_each(|vote| block_on(votes::close_vote_with(&self.seeded.db, vote, &io)));
        let out = io.finish();
        self.finish(out);
        result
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
        let message_id = message_id(post_id);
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
            let io = SimIo::new(self, user, None);
            Self::step(
                &io,
                block_on(votes::handle_vote_reaction_with(
                    &self.seeded.db,
                    BOT_USER_ID,
                    message_id,
                    user_id,
                    &emoji,
                    change,
                    &io,
                )),
            );
            let out = io.finish();
            self.finish(out);
        }
    }

    fn click_command(&mut self, user: &str, user_id: u64, label: &str) {
        let found = self.pending.iter().rposition(|p| {
            p.asked.prompt.user_id == user_id && button(&p.asked.prompt, label).is_some()
        });
        let Some(index) = found else {
            return self.ephemeral(user, no_button(label));
        };
        let pending = self.pending.remove(index);
        let Some(button) = button(&pending.asked.prompt, label).cloned() else {
            return;
        };
        self.history.push(Event::Click {
            user: user.to_string(),
            prompt: pending.prompt,
            label: button.label,
        });
        let io = SimIo::new(self, user, None);
        let answered = command::answer(&io, &self.seeded.db, &pending.asked, button.id);
        Self::step(&io, block_on(answered));
        let out = io.finish();
        self.finish(out);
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

    fn parse(&self, user_id: u64, args: &[&str]) -> Result<Option<Command>, Error> {
        let command = match args {
            ["log", rest @ ..] => {
                let (pos, opts) = parse_args(rest);
                only(
                    &opts,
                    &["group", "activity_type", "user2", "user3", "image"],
                )?;
                let activity_type = opt(&opts, "activity_type")
                    .or_else(|| pos.last().copied())
                    .ok_or("Missing activity_type.")?
                    .to_string();
                let image = opt(&opts, "image").map(|name| {
                    let filename = if name.ends_with(".png") {
                        name.to_string()
                    } else {
                        format!("{name}.png")
                    };
                    let (ch, mid) = (self.seeded.channel_id, message_id(self.post_count + 1));
                    Image {
                        url: format!(
                            "https://cdn.discordapp.com/attachments/{ch}/{mid}/{filename}"
                        ),
                        filename,
                    }
                });
                Command::Log {
                    activity_type,
                    others: self.parse_users(&opts)?,
                    image,
                }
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
                let activity_type = opt(&opts, "activity_type")
                    .or_else(|| pos.last().copied())
                    .ok_or("Missing activity_type.")?
                    .to_string();
                Command::LogPast {
                    activity_type,
                    weeks_ago,
                    others: self.parse_users(&opts)?,
                }
            }
            ["dispute", rest @ ..] => {
                let (pos, opts) = parse_args(rest);
                only(&opts, &[])?;
                let raw = pos.first().copied().ok_or("Missing workout.")?;
                if pos.len() > 1 {
                    return Err("Too many arguments for dispute.".into());
                }
                let post: usize = raw.parse().map_err(|_| "Pick a workout from the list.")?;
                let log_id =
                    q::get_disputable_postings(&self.seeded.db.conn(), self.seeded.guild_id)?
                        .into_iter()
                        .find(|p| p.message.is_some_and(|m| m.message_id == message_id(post)))
                        .map_or(-1, |p| p.log_id);
                Command::Dispute { log_id }
            }
            ["loa", "request", rest @ ..] => {
                let (pos, opts) = parse_args(rest);
                only(&opts, &[])?;
                let weeks = pos.first().copied().ok_or("Missing weeks.")?.to_string();
                if pos.len() > 2 {
                    return Err("Too many arguments for loa request.".into());
                }
                Command::LoaRequest {
                    weeks,
                    start_date: pos.get(1).map(|s| s.to_string()),
                }
            }
            ["season", sub, rest @ ..] => {
                let (_, opts) = parse_args(rest);
                match *sub {
                    "new" | "end" => {
                        only(&opts, &["include_current_week"])?;
                        let include_current_week = match opt(&opts, "include_current_week") {
                            Some(v) if v.eq_ignore_ascii_case("true") => true,
                            Some(v) if v.eq_ignore_ascii_case("false") => false,
                            Some(_) => {
                                return Err("include_current_week must be true or false.".into());
                            }
                            None => return Err("Missing include_current_week.".into()),
                        };
                        if !self.admins.contains(&user_id) {
                            return Err(core::MissingPermissions.into());
                        }
                        if *sub == "new" {
                            Command::SeasonNew {
                                include_current_week,
                            }
                        } else {
                            Command::SeasonEnd {
                                include_current_week,
                            }
                        }
                    }
                    "list" => {
                        only(&opts, &[])?;
                        Command::SeasonList
                    }
                    _ => return Err(format!("Unknown command /gym season {sub}.").into()),
                }
            }
            _ => return Err(format!("Unknown command /gym {}.", args.join(" ")).into()),
        };
        Ok(Some(command))
    }

    fn gym_command(&mut self, user: &str, user_id: u64, line: &str, args: &[&str]) {
        let parsed = self.parse(user_id, args);
        let preview = match &parsed {
            Ok(Some(Command::Log {
                image: Some(image), ..
            })) => Some(image.filename.clone()),
            _ => None,
        };
        let channel_id = self.seeded.channel_id;
        let io = SimIo::new(self, user, Some(line));
        let ran = match parsed {
            Ok(Some(command)) => {
                let (db, guild_id) = (&self.seeded.db, self.seeded.guild_id);
                let run = command::run(&io, &io, &io, db, guild_id, channel_id, user_id, command);
                block_on(run).map(Some)
            }
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        };
        let ran = match ran {
            Ok(ran) => ran,
            Err(e) => {
                Self::step(&io, Err(e));
                None
            }
        };
        if io.unanswered() {
            io.no_response();
        }
        let mut out = io.finish();
        match ran {
            Some(Ran::Logged(message, logged)) => {
                if let (Some(name), Some(&log_id)) = (preview, logged.log_ids.first()) {
                    let bytes = self.seeded.photo_for(logged.users[0], log_id);
                    if let Some(post) = out.post_mut(message) {
                        post.files.push(File::link_preview(name, bytes));
                    }
                }
            }
            Some(Ran::Asked(asked)) => self.pending.push(Pending {
                prompt: out.prompts,
                at: self.seeded.now,
                asked,
            }),
            Some(Ran::Done) | None => {}
        }
        self.finish(out);
    }
}

/// The sim's reply to a `/click` that matches none of the user's open prompts.
pub fn no_button(label: &str) -> String {
    format!("No button labelled {label}.")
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
            (Some(id), Some((&"/click", args))) => self.click_command(user, id, &args.join(" ")),
            (Some(id), Some((&"/gym", args))) => self.gym_command(user, id, line, args),
            (Some(_), _) => {
                self.history.push(Event::Command {
                    user: user.to_string(),
                    line: line.to_string(),
                    deferred: None,
                });
                self.ephemeral(user, format!("Unknown command: {line}"));
            }
        }
        self.history[start..].to_vec()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::pin::Pin;

    use super::*;
    use crate::core::reactions::FIRE;
    use crate::core::respond::{Avatars, Channel, Prompt};
    use crate::core::{People, loa};
    use crate::db::gym::models::{MessageRef, VoteRecord};
    use crate::tasks::gym::votes::{Tally, VoteIo};

    #[derive(Debug, Clone, PartialEq)]
    enum Step {
        Defer(Visibility),
        Reply(Visibility),
        Prompt(Vec<&'static str>),
        Send,
        React(String),
    }

    struct Recorder {
        now: DateTime<Utc>,
        messages: Mutex<usize>,
        steps: Mutex<Vec<Step>>,
        avatars: Mutex<Vec<Avatars>>,
    }

    impl Recorder {
        fn new(now: DateTime<Utc>) -> Self {
            Self {
                now,
                messages: Mutex::default(),
                steps: Mutex::default(),
                avatars: Mutex::default(),
            }
        }

        fn record(&self, step: Step) {
            self.steps.lock().unwrap().push(step);
        }

        fn message(&self) -> MessageRef {
            let mut sent = self.messages.lock().unwrap();
            *sent += 1;
            MessageRef {
                channel_id: 1,
                message_id: message_id(*sent),
            }
        }
    }

    impl Respond for Recorder {
        async fn defer(&self, visibility: Visibility) -> Result<(), Error> {
            self.record(Step::Defer(visibility));
            Ok(())
        }

        async fn reply(&self, _content: String, visibility: Visibility) -> Result<(), Error> {
            self.record(Step::Reply(visibility));
            Ok(())
        }

        async fn prompt(&self, prompt: &Prompt) -> Result<(), Error> {
            self.record(Step::Prompt(prompt.buttons.iter().map(|b| b.id).collect()));
            Ok(())
        }

        async fn replied(&self) -> Option<MessageRef> {
            Some(self.message())
        }
    }

    impl Channel for Recorder {
        fn now(&self) -> DateTime<Utc> {
            self.now
        }

        async fn people(&self, _guild_id: u64, _user_ids: &[u64], avatars: Avatars) -> People {
            self.avatars.lock().unwrap().push(avatars);
            People::default()
        }

        async fn send(&self, _channel_id: u64, _post: Post) -> Result<MessageRef, Error> {
            self.record(Step::Send);
            Ok(self.message())
        }

        async fn react(&self, _message: MessageRef, emoji: &str) -> Result<(), Error> {
            self.record(Step::React(emoji.to_string()));
            Ok(())
        }
    }

    impl VoteIo for Recorder {
        fn tally<'a>(
            &'a self,
            _vote: &'a VoteRecord,
            _voters: &'a [u64],
        ) -> Pin<Box<dyn Future<Output = Tally> + Send + 'a>> {
            Box::pin(async { Tally::default() })
        }

        fn announce<'a>(
            &'a self,
            _vote: &'a VoteRecord,
            _reply: String,
        ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
            self.record(Step::Send);
            Box::pin(async { Ok(()) })
        }

        fn remove_user_reaction<'a>(
            &'a self,
            _message: MessageRef,
            _user_id: u64,
            _emoji: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn variant(command: &Command) -> &'static str {
        match command {
            Command::Log { .. } => "log",
            Command::LogPast { .. } => "log_past",
            Command::Dispute { .. } => "dispute",
            Command::LoaRequest { .. } => "loa request",
            Command::SeasonNew { .. } => "season new",
            Command::SeasonEnd { .. } => "season end",
            Command::SeasonList => "season list",
        }
    }

    #[test]
    fn every_sim_command_runs_the_shared_discord_plan() {
        use Step::{Defer, Reply, Send};
        use Visibility::{Ephemeral, Public};
        let sim = Sim::demo();
        let (db, guild) = (&sim.seeded.db, sim.seeded.guild_id);
        let cast = sim.cast();
        let react = |emoji: &str| Step::React(emoji.to_string());
        let vote = || VOTE_EMOJIS.map(react);
        let rows: [(usize, &str, Vec<Step>); 10] = [
            (1, "log push", vec![Reply(Public), react(FIRE)]),
            (1, "log_past pull 1", vec![Reply(Public)]),
            (
                2,
                "dispute 1",
                [
                    vec![Defer(Ephemeral), Send],
                    vote().to_vec(),
                    vec![Reply(Ephemeral)],
                ]
                .concat(),
            ),
            (
                3,
                "loa request 1",
                vec![Step::Prompt(vec![loa::CONFIRM, loa::CANCEL])],
            ),
            (3, loa::CONFIRM, [vec![Send], vote().to_vec()].concat()),
            (
                4,
                "loa request 1 2026-12-27",
                vec![Step::Prompt(vec![
                    loa::CONFIRM_EXTRA,
                    loa::CONFIRM,
                    loa::CANCEL,
                ])],
            ),
            (4, loa::CANCEL, Vec::new()),
            (0, "season list", vec![Reply(Public)]),
            (
                0,
                "season new include_current_week:false",
                [vec![Defer(Public), Reply(Public)], vec![Send; 9]].concat(),
            ),
            (
                0,
                "season end include_current_week:false",
                vec![Defer(Public), Reply(Public)],
            ),
        ];
        let rec = Recorder::new(sim.seeded.now);
        let (mut asked, mut covered) = (None, BTreeSet::new());
        for (who, line, expected) in rows {
            let user_id = cast[who].user_id();
            rec.steps.lock().unwrap().clear();
            if let Some(button) = [loa::CONFIRM, loa::CANCEL].into_iter().find(|b| *b == line) {
                let asked = asked.take().expect("a prompt is up");
                block_on(command::answer(&rec, db, &asked, button)).unwrap();
            } else {
                let args: Vec<_> = line.split_whitespace().collect();
                let parsed = sim.parse(user_id, &args).unwrap().unwrap();
                covered.insert(variant(&parsed));
                let ran = command::run(
                    &rec,
                    &rec,
                    &rec,
                    db,
                    guild,
                    sim.seeded.channel_id,
                    user_id,
                    parsed,
                );
                if let Ran::Asked(a) = block_on(ran).unwrap() {
                    asked = Some(a);
                }
            }
            assert_eq!(*rec.steps.lock().unwrap(), expected, "{line}");
        }
        let all = [
            "dispute",
            "loa request",
            "log",
            "log_past",
            "season end",
            "season list",
            "season new",
        ];
        assert_eq!(covered, BTreeSet::from(all));
    }

    #[test]
    fn only_the_season_close_downloads_avatars() {
        let sim = Sim::demo();
        let (db, guild) = (&sim.seeded.db, sim.seeded.guild_id);
        let rec = Recorder::new(sim.seeded.now);
        let config = crate::db::gym::queries::get_guild_config(&db.conn(), guild)
            .unwrap()
            .unwrap();
        let weekly =
            crate::tasks::gym::weekly_check::post_rollover(&rec, &rec, db, &config, |_, _| {
                Ok(Vec::new())
            });
        block_on(weekly).unwrap();
        let admin = sim.cast()[0].user_id();
        let args = ["season", "end", "include_current_week:true"];
        let close = sim.parse(admin, &args).unwrap().unwrap();
        let channel = sim.seeded.channel_id;
        block_on(command::run(
            &rec, &rec, &rec, db, guild, channel, admin, close,
        ))
        .unwrap();
        assert_eq!(
            *rec.avatars.lock().unwrap(),
            [Avatars::Skip, Avatars::Skip, Avatars::Download]
        );
    }

    #[test]
    fn a_command_the_bot_leaves_unanswered_emits_no_response() {
        let sim = Sim::demo();
        let user = sim.users()[1].clone();
        let io = SimIo::new(&sim, &user, Some("/gym season end"));
        io.no_response();
        let out = io.finish();
        assert_eq!(
            out.events,
            [
                Event::Command {
                    user: user.clone(),
                    line: "/gym season end".to_string(),
                    deferred: None,
                },
                Event::NoResponse { user },
            ]
        );
    }
}

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use gym_tracker_bot::core::Post;
use gym_tracker_bot::core::respond::{Button, Visibility};
use gym_tracker_bot::sim::{Author, Event};
use petname::{Generator, Petnames};
use rand::SeedableRng;
use rand::rngs::StdRng;
use ratatui::style::Color;

use crate::palette;

#[derive(Debug, Clone, PartialEq)]
pub struct Bot {
    pub name: String,
    pub color: Color,
    pub avatar: String,
}

impl Bot {
    pub fn named(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            color: palette::NAME,
            avatar: initials(&name),
            name,
        }
    }

    pub fn generated<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut seed = 0xcbf2_9ce4_8422_2325u64;
        for name in names {
            for byte in name.bytes() {
                seed ^= u64::from(byte);
                seed = seed.wrapping_mul(0x0000_0100_0000_01b3);
            }
            seed ^= 0xff;
            seed = seed.wrapping_mul(0x0000_0100_0000_01b3);
        }
        let words = Petnames::default();
        let mut rng = StdRng::seed_from_u64(seed);
        let mut pet = String::new();
        words.generate_into(&mut pet, &mut rng, 2, "-");
        Self::named(format!("{pet} Bot"))
    }
}

impl Default for Bot {
    fn default() -> Self {
        Self::named("Test Bot")
    }
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

struct CommandNode {
    name: String,
    subcommands: Vec<CommandNode>,
}

static COMMANDS: LazyLock<Vec<CommandNode>> = LazyLock::new(|| {
    fn walk(
        command: &poise::Command<gym_tracker_bot::Data, gym_tracker_bot::Error>,
    ) -> CommandNode {
        CommandNode {
            name: command.name.clone(),
            subcommands: command.subcommands.iter().map(walk).collect(),
        }
    }
    gym_tracker_bot::commands::commands()
        .iter()
        .map(walk)
        .collect()
});

#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    pub user: String,
    pub line: String,
    pub deferred: Option<Audience>,
}

impl Invocation {
    fn from_event(user: &str, line: &str, deferred: Option<Visibility>) -> Self {
        Self {
            user: user.to_string(),
            line: line.to_string(),
            deferred: deferred.map(|visibility| match visibility {
                Visibility::Public => Audience::Everyone,
                Visibility::Ephemeral => Audience::Only(user.to_string()),
            }),
        }
    }

    pub fn command(&self) -> String {
        let tokens: Vec<&str> = self
            .line
            .trim()
            .trim_start_matches('/')
            .split_whitespace()
            .collect();
        let Some(first) = tokens.first() else {
            return String::new();
        };
        let Some(mut node) = COMMANDS.iter().find(|node| node.name == *first) else {
            return (*first).to_string();
        };
        let mut take = 1;
        if let Some(token) = tokens.get(1) {
            let Some(sub) = node.subcommands.iter().find(|sub| sub.name == *token) else {
                return tokens[..2].join(" ");
            };
            node = sub;
            take = 2;
            while let Some(next) = tokens.get(take) {
                let Some(sub) = node.subcommands.iter().find(|sub| sub.name == *next) else {
                    break;
                };
                node = sub;
                take += 1;
            }
        }
        tokens[..take].join(" ")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Post {
        id: usize,
        author: Author,
        post: Post,
    },
    Ephemeral {
        user: String,
        text: String,
    },
    NoResponse {
        user: String,
    },
    Prompt {
        id: usize,
        user: String,
        text: String,
        buttons: Vec<Button>,
    },
}

impl Reply {
    pub fn audience(&self) -> Audience {
        match self {
            Reply::Post { .. } => Audience::Everyone,
            Reply::Ephemeral { user, .. }
            | Reply::Prompt { user, .. }
            | Reply::NoResponse { user } => Audience::Only(user.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Clock(DateTime<Utc>),
    Command(Invocation),
    Reply {
        invoked: Option<Invocation>,
        reply: Reply,
    },
    Prompt {
        id: usize,
        user: String,
        text: String,
        buttons: Vec<Button>,
    },
    Click {
        prompt: usize,
    },
    Reaction {
        user: String,
        emoji: String,
        post_id: usize,
        added: bool,
    },
}

impl Step {
    pub fn visible_to(&self, viewer: &str) -> bool {
        match self {
            Step::Reply { reply, .. } => reply.audience().visible_to(viewer),
            Step::Prompt { user, .. } => Audience::Only(user.clone()).visible_to(viewer),
            Step::Clock(_) => false,
            _ => true,
        }
    }
}

fn reply(event: &Event) -> Option<Reply> {
    match event {
        Event::Post { id, author, post } => Some(Reply::Post {
            id: *id,
            author: author.clone(),
            post: post.clone(),
        }),
        Event::Ephemeral { user, text } => Some(Reply::Ephemeral {
            user: user.clone(),
            text: text.clone(),
        }),
        Event::NoResponse { user } => Some(Reply::NoResponse { user: user.clone() }),
        Event::Prompt {
            id,
            user,
            text,
            buttons,
        } => Some(Reply::Prompt {
            id: *id,
            user: user.clone(),
            text: text.clone(),
            buttons: buttons.clone(),
        }),
        _ => None,
    }
}

pub fn steps(events: &[Event]) -> Vec<Step> {
    let mut out = Vec::with_capacity(events.len());
    let mut i = 0;
    while i < events.len() {
        let mut advance = 1;
        let step = match &events[i] {
            Event::Command {
                user,
                line,
                deferred,
            } => {
                let invocation = Invocation::from_event(user, line, *deferred);
                let paired = events
                    .get(i + 1)
                    .and_then(|next| match next {
                        Event::Post {
                            author: Author::Bot,
                            ..
                        }
                        | Event::Ephemeral { .. }
                        | Event::NoResponse { .. }
                        | Event::Prompt { .. } => reply(next),
                        _ => None,
                    })
                    .filter(|r| {
                        !matches!(
                            r,
                            Reply::Ephemeral { user, .. }
                                | Reply::Prompt { user, .. }
                                | Reply::NoResponse { user }
                                if *user != invocation.user
                        )
                    });
                match paired {
                    Some(reply) => {
                        advance = 2;
                        Step::Reply {
                            invoked: Some(invocation),
                            reply,
                        }
                    }
                    None => Step::Command(invocation),
                }
            }
            Event::Post { .. } | Event::Ephemeral { .. } | Event::NoResponse { .. } => {
                Step::Reply {
                    invoked: None,
                    reply: reply(&events[i]).unwrap(),
                }
            }
            Event::Prompt {
                id,
                user,
                text,
                buttons,
            } => Step::Prompt {
                id: *id,
                user: user.clone(),
                text: text.clone(),
                buttons: buttons.clone(),
            },
            Event::Click { prompt, .. } => Step::Click { prompt: *prompt },
            Event::Reaction {
                user,
                emoji,
                post_id,
                added,
            } => Step::Reaction {
                user: user.clone(),
                emoji: emoji.clone(),
                post_id: *post_id,
                added: *added,
            },
            Event::Clock(at) => Step::Clock(*at),
        };
        out.push(step);
        i += advance;
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Command(Invocation),
    Reply {
        invoked: Option<Invocation>,
        reply: Reply,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub at: DateTime<Utc>,
    pub body: Body,
}

impl Entry {
    pub fn visible_to(&self, viewer: &str) -> bool {
        match &self.body {
            Body::Reply { reply, .. } => reply.audience().visible_to(viewer),
            Body::Command(_) => true,
        }
    }

    pub fn author(&self) -> Option<Author> {
        match &self.body {
            Body::Reply {
                reply: Reply::Post { author, .. },
                ..
            } => Some(author.clone()),
            Body::Command(_) => None,
            _ => Some(Author::Bot),
        }
    }

    fn ephemeral(&self) -> bool {
        matches!(
            self.body,
            Body::Reply {
                reply: Reply::Ephemeral { .. } | Reply::Prompt { .. } | Reply::NoResponse { .. },
                ..
            }
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reactions {
    pub emoji: String,
    pub users: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Audience {
    Everyone,
    Only(String),
}

impl Audience {
    pub fn visible_to(&self, viewer: &str) -> bool {
        !matches!(self, Audience::Only(user) if user != viewer)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    Thinking {
        invoked: Invocation,
        audience: Audience,
    },
    Typing(String),
}

#[derive(Debug, Clone)]
pub struct Feed {
    pub entries: Vec<Entry>,
    pub reactions: BTreeMap<usize, Vec<Reactions>>,
    pub clock: DateTime<Utc>,
    pub pending: Option<Pending>,
    pub bot: Bot,
}

impl Feed {
    pub fn new(clock: DateTime<Utc>) -> Self {
        Self {
            entries: Vec::new(),
            reactions: BTreeMap::new(),
            clock,
            pending: None,
            bot: Bot::default(),
        }
    }

    pub fn apply(&mut self, step: &Step) {
        self.pending = None;
        let at = self.clock;
        match step {
            Step::Clock(now) => self.clock = *now,
            Step::Reply { invoked, reply } => {
                self.push(
                    at,
                    Body::Reply {
                        invoked: invoked.clone(),
                        reply: reply.clone(),
                    },
                );
            }
            Step::Prompt {
                id,
                user,
                text,
                buttons,
            } => {
                self.push(
                    at,
                    Body::Reply {
                        invoked: None,
                        reply: Reply::Prompt {
                            id: *id,
                            user: user.clone(),
                            text: text.clone(),
                            buttons: buttons.clone(),
                        },
                    },
                );
            }
            Step::Click { prompt } => {
                self.entries.retain(|entry| {
                    !matches!(
                        &entry.body,
                        Body::Reply {
                            reply: Reply::Prompt { id, .. },
                            ..
                        } if id == prompt
                    )
                });
            }
            Step::Command(invocation) => self.push(at, Body::Command(invocation.clone())),
            Step::Reaction {
                user,
                emoji,
                post_id,
                added,
            } => self.react(*post_id, emoji, user, *added),
        }
    }

    fn push(&mut self, at: DateTime<Utc>, body: Body) {
        if let Body::Reply {
            invoked,
            reply: incoming @ Reply::Prompt { id, .. },
        } = &body
            && let Some(entry) = self.entries.iter_mut().find(|entry| {
                matches!(
                    &entry.body,
                    Body::Reply {
                        reply: Reply::Prompt { id: existing, .. },
                        ..
                    } if existing == id
                )
            })
            && let Body::Reply {
                invoked: existing_invoked,
                reply: existing_reply,
            } = &mut entry.body
        {
            if invoked.is_some() {
                *existing_invoked = invoked.clone();
            }
            *existing_reply = incoming.clone();
            return;
        }
        if let Body::Reply {
            reply: Reply::Post { id, post, .. },
            ..
        } = &body
        {
            let bot = self.bot.name.clone();
            for emoji in &post.react_with {
                self.react(*id, emoji, &bot, true);
            }
        }
        self.entries.push(Entry { at, body });
    }

    pub fn reactions_on(&self, post_id: usize) -> &[Reactions] {
        self.reactions.get(&post_id).map_or(&[], Vec::as_slice)
    }

    fn react(&mut self, post_id: usize, emoji: &str, user: &str, added: bool) {
        let list = self.reactions.entry(post_id).or_default();
        if added {
            match list.iter_mut().find(|r| r.emoji == emoji) {
                Some(group) if !group.users.iter().any(|u| u == user) => {
                    group.users.push(user.into())
                }
                Some(_) => {}
                None => list.push(Reactions {
                    emoji: emoji.into(),
                    users: vec![user.into()],
                }),
            }
        } else if let Some(i) = list.iter().position(|r| r.emoji == emoji) {
            list[i].users.retain(|u| u != user);
            if list[i].users.is_empty() {
                list.remove(i);
            }
        }
    }
}

pub fn starts_group(previous: Option<&Entry>, entry: &Entry) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    matches!(
        entry.body,
        Body::Reply {
            invoked: Some(_),
            ..
        }
    ) || entry.ephemeral()
        || previous.ephemeral()
        || previous.author().is_none()
        || previous.author() != entry.author()
        || entry.at - previous.at > Duration::minutes(7)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{
        apply, at, bot_post, clock, command, command_entry, deferred_command, ephemeral,
        ephemeral_entry, ephemeral_reply, feed_with, no_response, post, post_event, post_reply,
        reaction, reply_entry,
    };

    #[test]
    fn pairing_reactions_and_grouping() {
        for (line, deferred, audience) in [
            (
                "/gym season end",
                Some(Visibility::Public),
                Some(Audience::Everyone),
            ),
            (
                "/gym log push image:x.png",
                Some(Visibility::Ephemeral),
                Some(Audience::Only("Adam".into())),
            ),
            ("/gym season list", None, None),
        ] {
            let invoke = match deferred {
                Some(visibility) => deferred_command("Adam", line, visibility),
                None => command("Adam", line),
            };
            let got = steps(&[invoke, bot_post(1, "reply", Vec::new())]);
            assert!(
                matches!(&got[..], [Step::Reply { invoked: Some(i), .. }] if i.deferred == audience),
                "{line}"
            );
        }
        let got = steps(&[command("Adam", "/gym season end"), no_response("Adam")]);
        assert!(
            matches!(
                &got[..],
                [Step::Reply {
                    invoked: Some(invoked),
                    reply: Reply::NoResponse { user },
                }] if invoked.user == "Adam" && user == "Adam"
            ),
            "{got:?}"
        );
        assert_eq!(
            Reply::NoResponse {
                user: "Adam".into()
            }
            .audience(),
            Audience::Only("Adam".into())
        );
        let got = steps(&[command("A", "/gym season new"), ephemeral("Jess", "wrong")]);
        assert!(matches!(
            &got[..],
            [Step::Command(_), Step::Reply { invoked: None, .. }]
        ));
        assert!(got[1].visible_to("Jess") && !got[1].visible_to("Adam"));
        for (line, command) in [
            (
                "/gym season end include_current_week:false",
                "gym season end",
            ),
            ("/gym season list", "gym season list"),
            ("/gym loa request 1", "gym loa request"),
            ("/gym log push image:bench.png", "gym log"),
            ("/gym log_past pull 2", "gym log_past"),
            ("/gym dispute #3", "gym dispute"),
            ("/dance now", "dance"),
        ] {
            let invocation = Invocation {
                user: "Adam".into(),
                line: line.into(),
                deferred: None,
            };
            assert_eq!(invocation.command(), command, "{line}");
        }
        let named = Bot::named("Test Bot");
        assert_eq!(
            (named.name.as_str(), named.avatar.as_str(), named.color),
            ("Test Bot", "TB", palette::NAME)
        );
        let mut custom = feed_with(&[]);
        custom.bot = Bot::named("Tester Bot");
        let mut hype = post("vote", Vec::new());
        hype.react_with = vec!["🔥".into()];
        apply(&mut custom, &[post_event(1, Author::Bot, hype)]);
        assert_eq!(custom.reactions_on(1)[0].users, ["Tester Bot"]);
        let eph_entry = ephemeral_entry(5, "Jess", "x");
        assert!(eph_entry.visible_to("Jess") && !eph_entry.visible_to("Adam"));
        assert_eq!(
            post_reply(1, Author::Bot, "x").audience(),
            Audience::Everyone
        );
        assert_eq!(
            ephemeral_reply("Jess", "x").audience(),
            Audience::Only("Jess".into())
        );
        let mut vote = post("vote", Vec::new());
        vote.react_with = vec!["✅".into(), "❌".into()];
        let mut f = feed_with(&[post_event(4, Author::Bot, vote)]);
        let state = |f: &Feed| {
            f.reactions_on(4)
                .iter()
                .map(|r| format!("{}:{}", r.emoji, r.users.join(",")))
                .collect::<Vec<_>>()
                .join("|")
        };
        let r = |u, e, add| reaction(u, e, 4, add);
        for (events, want) in [
            (
                vec![r("Jess", "✅", true), r("Jess", "✅", true)],
                "✅:Test Bot,Jess|❌:Test Bot",
            ),
            (
                vec![r("Marco", "🔥", true)],
                "✅:Test Bot,Jess|❌:Test Bot|🔥:Marco",
            ),
            (
                vec![r("Marco", "🔥", false)],
                "✅:Test Bot,Jess|❌:Test Bot",
            ),
            (vec![r("Test Bot", "✅", false)], "✅:Jess|❌:Test Bot"),
            (vec![r("Test Bot", "❌", false)], "✅:Jess"),
        ] {
            apply(&mut f, &events);
            assert_eq!(state(&f), want);
        }
        let mut clocked = feed_with(&[bot_post(1, "a", Vec::new())]);
        apply(&mut clocked, &[clock(at(10)), bot_post(2, "b", Vec::new())]);
        assert_eq!((clocked.entries[1].at, clocked.clock), (at(10), at(10)));
        let reply = |id| post_reply(id, Author::Bot, "x");
        let base = reply_entry(5, None, reply(6));
        let within = reply_entry(11, None, reply(6));
        let seven = reply_entry(12, None, reply(6));
        let after = reply_entry(13, None, reply(6));
        let invoked = reply_entry(5, Some("/gym log push"), reply(6));
        let other = reply_entry(5, None, post_reply(6, Author::User("Jess".into()), "x"));
        let cmd = command_entry(5, "/time +1h");
        let eph = ephemeral_entry(5, "Jess", "x");
        for (prev, next, want) in [
            (None, &base, true),
            (Some(&base), &within, false),
            (Some(&base), &seven, false),
            (Some(&base), &after, true),
            (Some(&base), &invoked, true),
            (Some(&base), &other, true),
            (Some(&cmd), &base, true),
            (Some(&eph), &base, true),
        ] {
            assert_eq!(starts_group(prev, next), want);
        }
    }
}

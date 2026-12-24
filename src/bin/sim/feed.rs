use chrono::{DateTime, Duration, Utc};
use gym_tracker_bot::core::Post;
use gym_tracker_bot::sim::{Author, Event};

pub const BOT_NAME: &str = "Strive Together";

#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    pub user: String,
    pub line: String,
}

impl Invocation {
    pub fn defers(&self) -> bool {
        let mut parts = self.line.split_whitespace();
        matches!(parts.next(), Some("/gym"))
            && matches!(parts.next(), Some("season"))
            && matches!(parts.next(), Some("new" | "end"))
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
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Clock(DateTime<Utc>),
    Command(Invocation),
    Reply {
        invoked: Option<Invocation>,
        reply: Reply,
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
            Step::Reply {
                reply: Reply::Ephemeral { user, .. },
                ..
            } => user == viewer,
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
        _ => None,
    }
}

pub fn steps(events: &[Event]) -> Vec<Step> {
    let mut steps = Vec::with_capacity(events.len());
    let mut i = 0;
    while i < events.len() {
        let step = match &events[i] {
            Event::Command { user, line } => {
                let invocation = Invocation {
                    user: user.clone(),
                    line: line.clone(),
                };
                let reply = match events.get(i + 1) {
                    Some(Event::Post { author: Author::Bot, .. }) | Some(Event::Ephemeral { .. }) => reply(&events[i + 1]),
                    _ => None,
                }
                .filter(|reply| !matches!(reply, Reply::Ephemeral { user, .. } if *user != invocation.user));
                match reply {
                    Some(reply) => {
                        i += 1;
                        Step::Reply {
                            invoked: Some(invocation),
                            reply,
                        }
                    }
                    None => Step::Command(invocation),
                }
            }
            event => match reply(event) {
                Some(reply) => Step::Reply {
                    invoked: None,
                    reply,
                },
                None => match event {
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
                    _ => unreachable!("handled above"),
                },
            },
        };
        steps.push(step);
        i += 1;
    }
    steps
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
        !matches!(&self.body, Body::Reply { reply: Reply::Ephemeral { user, .. }, .. } if user != viewer)
    }

    pub fn author(&self) -> Option<&str> {
        match &self.body {
            Body::Command(_) => None,
            Body::Reply {
                reply:
                    Reply::Post {
                        author: Author::User(name),
                        ..
                    },
                ..
            } => Some(name),
            _ => Some(BOT_NAME),
        }
    }

    fn ephemeral(&self) -> bool {
        matches!(
            self.body,
            Body::Reply {
                reply: Reply::Ephemeral { .. },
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
    pub reactions: Vec<(usize, Vec<Reactions>)>,
    pub clock: DateTime<Utc>,
    pub pending: Option<Pending>,
}

impl Feed {
    pub fn new(clock: DateTime<Utc>) -> Self {
        Self {
            entries: Vec::new(),
            reactions: Vec::new(),
            clock,
            pending: None,
        }
    }

    pub fn apply(&mut self, step: &Step) {
        self.pending = None;
        let at = self.clock;
        match step {
            Step::Clock(now) => self.clock = *now,
            Step::Command(invocation) => self.entries.push(Entry {
                at,
                body: Body::Command(invocation.clone()),
            }),
            Step::Reply { invoked, reply } => {
                if let Reply::Post { id, post, .. } = reply {
                    for emoji in &post.react_with {
                        self.react(*id, emoji, BOT_NAME, true);
                    }
                }
                self.entries.push(Entry {
                    at,
                    body: Body::Reply {
                        invoked: invoked.clone(),
                        reply: reply.clone(),
                    },
                });
            }
            Step::Reaction {
                user,
                emoji,
                post_id,
                added,
            } => self.react(*post_id, emoji, user, *added),
        }
    }

    pub fn reactions_on(&self, post_id: usize) -> &[Reactions] {
        self.reactions
            .iter()
            .find(|(id, _)| *id == post_id)
            .map_or(&[], |(_, list)| list.as_slice())
    }

    fn react(&mut self, post_id: usize, emoji: &str, user: &str, added: bool) {
        if !self.reactions.iter().any(|(id, _)| *id == post_id) {
            self.reactions.push((post_id, Vec::new()));
        }
        let list = &mut self
            .reactions
            .iter_mut()
            .find(|(id, _)| *id == post_id)
            .expect("just pushed")
            .1;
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

/// Discord starts a new message group (avatar, name, time) unless the previous message is by the
/// same author, within seven minutes, on the same day, and this one isn't a command reply.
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
        || entry.at.date_naive() != previous.at.date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{at, bot_post, command, ephemeral, files, post};
    #[test]
    fn pairs_commands_and_groups_messages() {
        let got = steps(&[
            command("Adam", "/gym season end"),
            bot_post(1, "ended", Vec::new()),
            bot_post(2, "w", files(1)),
            command("Jess", "/gym goal view"),
            ephemeral("Jess", "goal"),
            command("Adam", "/time +7d"),
            Event::Clock(at(0)),
        ]);
        assert_eq!(got.len(), 5);
        assert!(
            matches!(&got[0], Step::Reply { invoked: Some(i), reply: Reply::Post { id: 1, .. } } if i.defers())
        );
        assert!(
            matches!(&got[1], Step::Reply { invoked: None, .. })
                && matches!(&got[2], Step::Reply { invoked: Some(i), .. } if !i.defers())
        );
        assert!(
            matches!(&got[3], Step::Command(i) if i.line == "/time +7d")
                && matches!(&got[4], Step::Clock(_))
        );
        let entry = |minute| Entry {
            at: at(minute),
            body: Body::Reply {
                invoked: None,
                reply: Reply::Post {
                    id: 6,
                    author: Author::Bot,
                    post: post("x", Vec::new()),
                },
            },
        };
        assert!(starts_group(None, &entry(5)) && !starts_group(Some(&entry(5)), &entry(11)));
    }
}

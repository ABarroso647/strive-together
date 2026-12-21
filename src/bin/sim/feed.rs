use chrono::{DateTime, Duration, Utc};
use gym_tracker_bot::core::Post;
use gym_tracker_bot::sim::{Author, Event};

pub const BOT_NAME: &str = "Strive Together";

#[derive(Debug, Clone, PartialEq)]
pub struct Invocation {
    pub user: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Clock(DateTime<Utc>),
    Command(Invocation),
    Post {
        invoked: Option<Invocation>,
        deferred: bool,
        id: usize,
        author: Author,
        post: Post,
    },
    Ephemeral {
        invoked: Option<Invocation>,
        deferred: bool,
        user: String,
        text: String,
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
            Step::Ephemeral { user, .. } => user == viewer,
            Step::Clock(_) => false,
            _ => true,
        }
    }
}

fn defers(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    matches!(parts.next(), Some("/gym"))
        && matches!(parts.next(), Some("season"))
        && matches!(parts.next(), Some("new" | "end"))
}

/// Pairs each command with the reply it got, the way Discord shows "X used /cmd" above the reply.
pub fn steps(events: &[Event]) -> Vec<Step> {
    let mut steps = Vec::with_capacity(events.len());
    let mut i = 0;
    while i < events.len() {
        match &events[i] {
            Event::Command { user, line } => {
                let invocation = Invocation {
                    user: user.clone(),
                    line: line.clone(),
                };
                let deferred = defers(&invocation.line);
                match events.get(i + 1) {
                    Some(Event::Post {
                        id,
                        author: Author::Bot,
                        post,
                    }) => {
                        steps.push(Step::Post {
                            invoked: Some(invocation),
                            deferred,
                            id: *id,
                            author: Author::Bot,
                            post: post.clone(),
                        });
                        i += 1;
                    }
                    Some(Event::Ephemeral { user: to, text }) if *to == invocation.user => {
                        steps.push(Step::Ephemeral {
                            invoked: Some(invocation),
                            deferred,
                            user: to.clone(),
                            text: text.clone(),
                        });
                        i += 1;
                    }
                    _ => steps.push(Step::Command(invocation)),
                }
            }
            Event::Post { id, author, post } => steps.push(Step::Post {
                invoked: None,
                deferred: false,
                id: *id,
                author: author.clone(),
                post: post.clone(),
            }),
            Event::Ephemeral { user, text } => steps.push(Step::Ephemeral {
                invoked: None,
                deferred: false,
                user: user.clone(),
                text: text.clone(),
            }),
            Event::Reaction {
                user,
                emoji,
                post_id,
                added,
            } => steps.push(Step::Reaction {
                user: user.clone(),
                emoji: emoji.clone(),
                post_id: *post_id,
                added: *added,
            }),
            Event::Clock(at) => steps.push(Step::Clock(*at)),
        }
        i += 1;
    }
    steps
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Command(Invocation),
    Post {
        invoked: Option<Invocation>,
        id: usize,
        author: Author,
        post: Post,
    },
    Ephemeral {
        invoked: Option<Invocation>,
        user: String,
        text: String,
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
            Body::Ephemeral { user, .. } => user == viewer,
            _ => true,
        }
    }

    pub fn author(&self) -> Option<&str> {
        match &self.body {
            Body::Command(_) => None,
            Body::Post {
                author: Author::User(name),
                ..
            } => Some(name),
            Body::Post { .. } | Body::Ephemeral { .. } => Some(BOT_NAME),
        }
    }

    pub fn invoked(&self) -> Option<&Invocation> {
        match &self.body {
            Body::Command(_) => None,
            Body::Post { invoked, .. } | Body::Ephemeral { invoked, .. } => invoked.as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reactions {
    pub emoji: String,
    pub users: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    Thinking {
        invoked: Invocation,
        only_for: Option<String>,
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
            Step::Post {
                invoked,
                id,
                author,
                post,
                ..
            } => {
                for emoji in &post.react_with {
                    self.react(*id, emoji, BOT_NAME, true);
                }
                self.entries.push(Entry {
                    at,
                    body: Body::Post {
                        invoked: invoked.clone(),
                        id: *id,
                        author: author.clone(),
                        post: post.clone(),
                    },
                });
            }
            Step::Ephemeral {
                invoked,
                user,
                text,
                ..
            } => self.entries.push(Entry {
                at,
                body: Body::Ephemeral {
                    invoked: invoked.clone(),
                    user: user.clone(),
                    text: text.clone(),
                },
            }),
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
        let index = match self.reactions.iter().position(|(id, _)| *id == post_id) {
            Some(index) => index,
            None => {
                self.reactions.push((post_id, Vec::new()));
                self.reactions.len() - 1
            }
        };
        let list = &mut self.reactions[index].1;
        let group = list.iter().position(|r| r.emoji == emoji);
        match (group, added) {
            (Some(g), true) => {
                if !list[g].users.iter().any(|u| u == user) {
                    list[g].users.push(user.to_string());
                }
            }
            (None, true) => list.push(Reactions {
                emoji: emoji.to_string(),
                users: vec![user.to_string()],
            }),
            (Some(g), false) => {
                list[g].users.retain(|u| u != user);
                if list[g].users.is_empty() {
                    list.remove(g);
                }
            }
            (None, false) => {}
        }
    }
}

/// Discord starts a new message group (avatar, name, time) unless the previous message is by the
/// same author, within seven minutes, on the same day, and this one isn't a command reply.
pub fn starts_group(previous: Option<&Entry>, entry: &Entry) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    entry.invoked().is_some()
        || matches!(entry.body, Body::Ephemeral { .. })
        || matches!(previous.body, Body::Ephemeral { .. })
        || previous.author().is_none()
        || previous.author() != entry.author()
        || entry.at - previous.at > Duration::minutes(7)
        || entry.at.date_naive() != previous.at.date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use gym_tracker_bot::core::File;

    fn post(content: &str, files: usize) -> Post {
        Post {
            content: content.to_string(),
            files: (0..files)
                .map(|i| File {
                    name: format!("{i}.png"),
                    bytes: Vec::new(),
                })
                .collect(),
            react_with: Vec::new(),
        }
    }

    fn command(user: &str, line: &str) -> Event {
        Event::Command {
            user: user.to_string(),
            line: line.to_string(),
        }
    }

    fn bot_post(id: usize, content: &str, files: usize) -> Event {
        Event::Post {
            id,
            author: Author::Bot,
            post: post(content, files),
        }
    }

    #[test]
    fn season_commands_defer_but_photo_logs_do_not() {
        let got = steps(&[
            command("Adam", "/gym season end"),
            bot_post(1, "ended", 0),
            bot_post(2, "wrapped", 1),
            command("Jess", "/gym goal view"),
            Event::Ephemeral {
                user: "Jess".into(),
                text: "Your goal".into(),
            },
        ]);
        assert_eq!(got.len(), 3);
        assert!(matches!(
            &got[0],
            Step::Post { invoked: Some(inv), deferred: true, id: 1, .. } if inv.user == "Adam"
        ));
        assert!(matches!(
            &got[1],
            Step::Post {
                invoked: None,
                id: 2,
                ..
            }
        ));
        assert!(matches!(
            &got[2],
            Step::Ephemeral { invoked: Some(_), deferred: false, user, .. } if user == "Jess"
        ));

        let logged = steps(&[
            command("Adam", "/gym log push image:bench.png"),
            bot_post(3, "logged", 1),
        ]);
        assert!(matches!(
            &logged[0],
            Step::Post {
                invoked: Some(_),
                deferred: false,
                id: 3,
                ..
            }
        ));
    }

    #[test]
    fn command_without_a_reply_stands_alone() {
        let at = Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap();
        let got = steps(&[command("Adam", "/time +7d"), Event::Clock(at)]);
        assert_eq!(
            got,
            vec![
                Step::Command(Invocation {
                    user: "Adam".into(),
                    line: "/time +7d".into()
                }),
                Step::Clock(at)
            ]
        );
    }

    #[test]
    fn reactions_accumulate_per_emoji_and_drop_when_empty() {
        let start = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();
        let mut feed = Feed::new(start);
        let mut with_reacts = post("vote", 0);
        with_reacts.react_with = vec!["✅".into(), "❌".into()];
        for step in steps(&[
            Event::Post {
                id: 4,
                author: Author::Bot,
                post: with_reacts,
            },
            Event::Reaction {
                user: "Jess".into(),
                emoji: "✅".into(),
                post_id: 4,
                added: true,
            },
            Event::Reaction {
                user: "Jess".into(),
                emoji: "✅".into(),
                post_id: 4,
                added: true,
            },
            Event::Reaction {
                user: "Marco".into(),
                emoji: "🔥".into(),
                post_id: 4,
                added: true,
            },
            Event::Reaction {
                user: "Marco".into(),
                emoji: "🔥".into(),
                post_id: 4,
                added: false,
            },
        ]) {
            feed.apply(&step);
        }
        assert_eq!(
            feed.reactions_on(4),
            &[
                Reactions {
                    emoji: "✅".into(),
                    users: vec![BOT_NAME.into(), "Jess".into()]
                },
                Reactions {
                    emoji: "❌".into(),
                    users: vec![BOT_NAME.into()]
                },
            ]
        );
    }

    #[test]
    fn clock_steps_stamp_later_entries() {
        let start = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();
        let later = Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap();
        let mut feed = Feed::new(start);
        for step in steps(&[
            bot_post(1, "a", 0),
            Event::Clock(later),
            bot_post(2, "b", 0),
        ]) {
            feed.apply(&step);
        }
        assert_eq!(feed.entries[0].at, start);
        assert_eq!(feed.entries[1].at, later);
        assert_eq!(feed.clock, later);
    }

    fn entry(minute: u32, body: Body) -> Entry {
        Entry {
            at: Utc.with_ymd_and_hms(2026, 12, 20, 12, minute, 0).unwrap(),
            body,
        }
    }

    fn plain(author: Author, invoked: bool) -> Body {
        Body::Post {
            invoked: invoked.then(|| Invocation {
                user: "Adam".into(),
                line: "/gym log push".into(),
            }),
            id: 0,
            author,
            post: post("x", 0),
        }
    }

    #[test]
    fn grouping_follows_discord_rules() {
        let bot = entry(0, plain(Author::Bot, false));
        assert!(starts_group(None, &bot));
        assert!(!starts_group(
            Some(&bot),
            &entry(6, plain(Author::Bot, false))
        ));
        assert!(starts_group(
            Some(&bot),
            &entry(8, plain(Author::Bot, false))
        ));
        assert!(starts_group(
            Some(&bot),
            &entry(1, plain(Author::Bot, true))
        ));
        assert!(starts_group(
            Some(&bot),
            &entry(1, plain(Author::User("Jess".into()), false))
        ));
        let cmd = entry(
            0,
            Body::Command(Invocation {
                user: "Adam".into(),
                line: "/time +1h".into(),
            }),
        );
        assert!(starts_group(
            Some(&cmd),
            &entry(0, plain(Author::Bot, false))
        ));
    }

    #[test]
    fn ephemeral_entries_are_only_visible_to_their_user() {
        let e = entry(
            0,
            Body::Ephemeral {
                invoked: None,
                user: "Jess".into(),
                text: "Only for Jess".into(),
            },
        );
        assert!(e.visible_to("Jess"));
        assert!(!e.visible_to("Adam"));
    }
}

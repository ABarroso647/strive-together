use chrono::{DateTime, Duration, Utc};
use gym_tracker_bot::core::Post;
use gym_tracker_bot::sim::{Author, Event};

pub const BOT_NAME: &str = "Strive Together";

#[derive(Debug, Clone, PartialEq)]
pub struct Invocation(pub String, pub String);

impl Invocation {
    pub fn defers(&self) -> bool {
        let mut parts = self.1.split_whitespace();
        matches!(
            (parts.next(), parts.next(), parts.next()),
            (Some("/gym"), Some("season"), Some("new" | "end"))
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Post(usize, Author, Post),
    Ephemeral(String, String),
}

impl Reply {
    pub fn audience(&self) -> Audience {
        match self {
            Reply::Post(..) => Audience::Everyone,
            Reply::Ephemeral(user, _) => Audience::Only(user.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Clock(DateTime<Utc>),
    Command(Invocation),
    Reply(Option<Invocation>, Reply),
    Reaction(String, String, usize, bool),
}

impl Step {
    pub fn visible_to(&self, viewer: &str) -> bool {
        match self {
            Step::Reply(_, reply) => reply.audience().visible_to(viewer),
            Step::Clock(_) => false,
            _ => true,
        }
    }
}

fn reply(event: &Event) -> Option<Reply> {
    match event {
        Event::Post { id, author, post } => Some(Reply::Post(*id, author.clone(), post.clone())),
        Event::Ephemeral { user, text } => Some(Reply::Ephemeral(user.clone(), text.clone())),
        _ => None,
    }
}

pub fn steps(events: &[Event]) -> Vec<Step> {
    let mut out = Vec::with_capacity(events.len());
    let mut i = 0;
    while i < events.len() {
        let mut advance = 1;
        let step = match &events[i] {
            Event::Command { user, line } => {
                let invocation = Invocation(user.clone(), line.clone());
                let paired = events.get(i + 1).and_then(|next| match next {
                    Event::Post {
                        author: Author::Bot,
                        ..
                    }
                    | Event::Ephemeral { .. } => reply(next),
                    _ => None,
                });
                match paired
                    .filter(|r| !matches!(r, Reply::Ephemeral(user, _) if *user != invocation.0))
                {
                    Some(reply) => {
                        advance = 2;
                        Step::Reply(Some(invocation), reply)
                    }
                    None => Step::Command(invocation),
                }
            }
            Event::Post { .. } | Event::Ephemeral { .. } => {
                Step::Reply(None, reply(&events[i]).unwrap())
            }
            Event::Reaction {
                user,
                emoji,
                post_id,
                added,
            } => Step::Reaction(user.clone(), emoji.clone(), *post_id, *added),
            Event::Clock(at) => Step::Clock(*at),
        };
        out.push(step);
        i += advance;
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry(pub DateTime<Utc>, pub Step);

impl Entry {
    pub fn visible_to(&self, viewer: &str) -> bool {
        !matches!(&self.1, Step::Reply(_, Reply::Ephemeral(user, _)) if user != viewer)
    }

    pub fn author(&self) -> Option<&str> {
        match &self.1 {
            Step::Command(_) => None,
            Step::Reply(_, Reply::Post(_, Author::User(name), _)) => Some(name),
            _ => Some(BOT_NAME),
        }
    }

    fn ephemeral(&self) -> bool {
        matches!(self.1, Step::Reply(_, Reply::Ephemeral(..)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reactions(pub String, pub Vec<String>);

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
    Thinking(Invocation, Audience),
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
            Step::Reaction(user, emoji, post_id, added) => {
                self.react(*post_id, emoji, user, *added)
            }
            _ => {
                if let Step::Reply(_, Reply::Post(id, _, post)) = step {
                    for emoji in &post.react_with {
                        self.react(*id, emoji, BOT_NAME, true);
                    }
                }
                self.entries.push(Entry(at, step.clone()));
            }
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
            .unwrap()
            .1;
        if added {
            if let Some(group) = list.iter_mut().find(|r| r.0 == emoji) {
                if !group.1.iter().any(|u| u == user) {
                    group.1.push(user.into());
                }
            } else {
                list.push(Reactions(emoji.into(), vec![user.into()]));
            }
        } else if let Some(i) = list.iter().position(|r| r.0 == emoji) {
            list[i].1.retain(|u| u != user);
            if list[i].1.is_empty() {
                list.remove(i);
            }
        }
    }
}

pub fn starts_group(previous: Option<&Entry>, entry: &Entry) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    matches!(entry.1, Step::Reply(Some(_), _))
        || entry.ephemeral()
        || previous.ephemeral()
        || previous.author().is_none()
        || previous.author() != entry.author()
        || entry.0 - previous.0 > Duration::minutes(7)
        || entry.0.date_naive() != previous.0.date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{
        apply, at, bot_post, clock, command, command_entry, ephemeral, ephemeral_entry,
        ephemeral_reply, feed_with, now, post, post_event, post_reply, reaction, reply_entry,
    };

    fn state(feed: &Feed) -> String {
        feed.reactions_on(4)
            .iter()
            .map(|r| format!("{}:{}", r.0, r.1.join(",")))
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn pairing_and_audience_cases() {
        for (line, defers) in [
            ("/gym season end", true),
            ("/gym season new", true),
            ("/gym log push image:x.png", false),
            ("/gym season list", false),
            ("/gym goal view", false),
        ] {
            let got = steps(&[command("Adam", line), bot_post(1, "reply", Vec::new())]);
            assert!(
                matches!(got.as_slice(), [Step::Reply(Some(i), _)] if i.defers() == defers),
                "{line}"
            );
        }
        let got = steps(&[command("A", "/gym season new"), ephemeral("Jess", "wrong")]);
        assert!(matches!(
            got.as_slice(),
            [Step::Command(_), Step::Reply(None, _)]
        ));
        assert!(got[1].visible_to("Jess") && !got[1].visible_to("Adam"));
        assert_eq!(
            post_reply(1, Author::Bot, "x").audience(),
            Audience::Everyone
        );
        assert_eq!(
            ephemeral_reply("Jess", "x").audience(),
            Audience::Only("Jess".into())
        );
    }

    #[test]
    fn reaction_clock_and_grouping_cases() {
        let mut vote = post("vote", Vec::new());
        vote.react_with = vec!["✅".into()];
        let mut f = feed_with(&[post_event(4, Author::Bot, vote)]);
        let r = |user, emoji, add| reaction(user, emoji, 4, add);
        let one = "✅:Strive Together,Jess";
        let both = "✅:Strive Together,Jess|🔥:Marco";
        for (events, want) in [
            (vec![r("Jess", "✅", true)], one),
            (vec![r("Jess", "✅", true)], one),
            (vec![r("Marco", "🔥", true)], both),
            (vec![r("Marco", "🔥", false)], one),
            (vec![r("Jess", "✅", false)], "✅:Strive Together"),
            (vec![r(BOT_NAME, "✅", false)], ""),
        ] {
            apply(&mut f, &events);
            assert_eq!(state(&f), want);
        }
        let mut clocked = feed_with(&[bot_post(1, "a", Vec::new())]);
        assert_eq!(clocked.entries[0].0, now());
        apply(&mut clocked, &[clock(at(10)), bot_post(2, "b", Vec::new())]);
        assert_eq!((clocked.entries[1].0, clocked.clock), (at(10), at(10)));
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
            (Some(&base), &eph, true),
            (Some(&eph), &base, true),
        ] {
            assert_eq!(starts_group(prev, next), want);
        }
    }
}

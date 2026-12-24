use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gym_tracker_bot::sim::Author;

use crate::feed::{Audience, BOT_NAME, Feed, Pending, Reply, Step};

/// Plays steps into the feed with Discord-like pacing: "thinking…" before deferred replies,
/// "typing…" before follow-up posts.
pub struct Player {
    queue: VecDeque<Step>,
    staged: Option<Step>,
    wait_until: Option<Instant>,
    speed: f64,
}

impl Player {
    pub fn new(speed: f64) -> Self {
        Self {
            queue: VecDeque::new(),
            staged: None,
            wait_until: None,
            speed: speed.max(0.01),
        }
    }

    pub fn enqueue(&mut self, steps: impl IntoIterator<Item = Step>) {
        self.queue.extend(steps);
    }

    pub fn finish(&mut self, feed: &mut Feed) {
        for step in self.staged.take().into_iter().chain(self.queue.drain(..)) {
            feed.apply(&step);
        }
        self.wait_until = None;
    }

    pub fn next_wake(&self) -> Option<Instant> {
        self.wait_until
    }

    pub fn tick(&mut self, now: Instant, feed: &mut Feed, viewer: &str) -> bool {
        let mut changed = false;
        let mut base = now;
        loop {
            if let Some(until) = self.wait_until {
                if now < until {
                    return changed;
                }
                base = until;
                self.wait_until = None;
            }
            if let Some(step) = self.staged.take() {
                feed.apply(&step);
                changed = true;
                self.wait(base, gap(&step, viewer));
                continue;
            }
            let Some(step) = self.queue.pop_front() else {
                return changed;
            };
            let (lead, pending) = lead(&step, viewer);
            if lead == 0 {
                feed.apply(&step);
                changed = true;
                self.wait(base, gap(&step, viewer));
                continue;
            }
            feed.pending = pending;
            changed = true;
            self.staged = Some(step);
            self.wait(base, lead);
        }
    }

    fn wait(&mut self, now: Instant, ms: u64) {
        if ms > 0 {
            self.wait_until = Some(now + Duration::from_secs_f64(ms as f64 / 1000.0 / self.speed));
        }
    }
}

fn lead(step: &Step, viewer: &str) -> (u64, Option<Pending>) {
    if !step.visible_to(viewer) {
        return (0, None);
    }
    match step {
        Step::Clock(_) | Step::Command(_) | Step::Reaction { .. } => (0, None),
        Step::Reply { invoked, reply } => match (invoked, reply) {
            (Some(inv), reply) if inv.defers() => match reply {
                Reply::Post { .. } => (
                    2500,
                    Some(Pending::Thinking {
                        invoked: inv.clone(),
                        audience: Audience::Everyone,
                    }),
                ),
                Reply::Ephemeral { user, .. } => (
                    1500,
                    Some(Pending::Thinking {
                        invoked: inv.clone(),
                        audience: Audience::Only(user.clone()),
                    }),
                ),
            },
            (Some(_), _) => (400, None),
            (None, Reply::Ephemeral { .. }) => (400, None),
            (None, Reply::Post { author, post, .. }) => match author {
                Author::Bot => (
                    if post.files.is_empty() { 1200 } else { 2000 },
                    Some(Pending::Typing(BOT_NAME.to_string())),
                ),
                Author::User(name) => (1200, Some(Pending::Typing(name.clone()))),
            },
        },
    }
}

fn gap(step: &Step, viewer: &str) -> u64 {
    if !step.visible_to(viewer) {
        return 0;
    }
    match step {
        Step::Clock(_) => 0,
        Step::Reaction { .. } => 100,
        Step::Command(_) => 400,
        Step::Reply { .. } => 600,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::{Audience, steps};
    use crate::fixture::{bot_post, command, feed as new_feed, files};
    use gym_tracker_bot::sim::Event;
    #[test]
    fn schedules_thinking_typing_speed_and_finish() {
        let mut p = Player::new(1.0);
        let mut f = new_feed();
        p.enqueue(steps(&[
            command("Adam", "/gym season end"),
            bot_post(1, "ended", Vec::new()),
            bot_post(2, "w", files(1)),
        ]));
        let t0 = Instant::now();
        let at = |n| t0 + Duration::from_millis(n);
        p.tick(t0, &mut f, "Adam");
        let thinking = matches!(
            f.pending,
            Some(Pending::Thinking {
                audience: Audience::Everyone,
                ..
            })
        );
        assert!(thinking && f.entries.is_empty());
        p.tick(at(2500), &mut f, "Adam");
        assert_eq!(f.entries.len(), 1);
        p.tick(at(3100), &mut f, "Adam");
        assert_eq!(f.pending, Some(Pending::Typing(BOT_NAME.into())));
        p.tick(at(5100), &mut f, "Adam");
        assert_eq!((f.entries.len(), p.next_wake()), (2, Some(at(5700))));
        let mut fast = Player::new(4.0);
        let mut typed = new_feed();
        let post = Event::Post {
            id: 1,
            author: Author::User("Marco".into()),
            post: crate::fixture::post("hi", Vec::new()),
        };
        fast.enqueue(steps(&[post]));
        fast.tick(t0, &mut typed, "Adam");
        assert_eq!(fast.next_wake(), Some(t0 + Duration::from_millis(300)));
        fast.finish(&mut typed);
        assert_eq!(
            (typed.entries.len(), typed.pending, fast.next_wake()),
            (1, None, None)
        );
    }
}

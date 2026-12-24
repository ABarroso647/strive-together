use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gym_tracker_bot::sim::Author;

use crate::feed::{BOT_NAME, Feed, Pending, Reply, Step};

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
        Step::Clock(_) | Step::Command(_) => (0, None),
        Step::Reaction { .. } => (500, None),
        Step::Reply { invoked, reply } => match (invoked, reply) {
            (Some(inv), reply) if inv.defers() => {
                let delay = if matches!(reply, Reply::Post { .. }) {
                    2500
                } else {
                    1500
                };
                (
                    delay,
                    Some(Pending::Thinking {
                        invoked: inv.clone(),
                        audience: reply.audience(),
                    }),
                )
            }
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
    use crate::fixture::{bot_post, command, ephemeral, feed as new_feed, files, reaction};

    #[test]
    fn deferred_reply_thinks_then_types_and_speeds_up() {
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
        assert!(
            matches!(
                f.pending,
                Some(Pending::Thinking {
                    audience: Audience::Everyone,
                    ..
                })
            ) && f.entries.is_empty()
        );
        p.tick(at(2499), &mut f, "Adam");
        assert!(f.entries.is_empty());
        p.tick(at(2500), &mut f, "Adam");
        assert_eq!((f.entries.len(), f.pending.clone()), (1, None));
        p.tick(at(3100), &mut f, "Adam");
        assert_eq!(f.pending, Some(Pending::Typing(BOT_NAME.into())));
        p.tick(at(5100), &mut f, "Adam");
        assert_eq!((f.entries.len(), p.next_wake()), (2, Some(at(5700))));

        let mut fast = Player::new(4.0);
        let mut speed = new_feed();
        fast.enqueue(steps(&[bot_post(1, "a", files(1))]));
        fast.tick(t0, &mut speed, "Adam");
        assert_eq!(fast.next_wake(), Some(t0 + Duration::from_millis(500)));
        fast.finish(&mut speed);
        assert_eq!(
            (speed.entries.len(), speed.pending, fast.next_wake()),
            (1, None, None)
        );
    }

    #[test]
    fn reaction_waits_500ms_before_showing() {
        let mut p = Player::new(1.0);
        let mut f = new_feed();
        p.enqueue(steps(&[reaction("Marco", "🔥", 1, true)]));
        let t0 = Instant::now();
        p.tick(t0, &mut f, "Adam");
        assert!(f.reactions_on(1).is_empty());
        p.tick(t0 + Duration::from_millis(499), &mut f, "Adam");
        assert!(f.reactions_on(1).is_empty());
        p.tick(t0 + Duration::from_millis(500), &mut f, "Adam");
        assert_eq!(f.reactions_on(1).len(), 1);
    }

    #[test]
    fn hidden_ephemerals_skip_waits_and_thinking_is_audienced() {
        let t0 = Instant::now();
        let mut p = Player::new(1.0);
        let mut f = new_feed();
        p.enqueue(steps(&[
            command("Jess", "/gym goal view"),
            ephemeral("Jess", "goal"),
            bot_post(3, "w", files(1)),
        ]));
        p.tick(t0, &mut f, "Adam");
        assert_eq!(f.pending, Some(Pending::Typing(BOT_NAME.into())));
        assert!(!f.entries[0].visible_to("Adam") && f.entries[0].visible_to("Jess"));

        let mut p = Player::new(1.0);
        let mut f = new_feed();
        p.enqueue(steps(&[
            command("Jess", "/gym goal view"),
            ephemeral("Jess", "goal"),
        ]));
        p.tick(t0, &mut f, "Jess");
        assert_eq!((f.entries.len(), f.pending.clone()), (0, None));
        p.tick(t0 + Duration::from_millis(399), &mut f, "Jess");
        assert_eq!(f.entries.len(), 0);
        p.tick(t0 + Duration::from_millis(400), &mut f, "Jess");
        assert_eq!((f.entries.len(), f.pending.clone()), (1, None));

        let mut p = Player::new(1.0);
        let mut f = new_feed();
        p.enqueue(steps(&[
            command("Jess", "/gym season end"),
            ephemeral("Jess", "denied"),
        ]));
        p.tick(t0, &mut f, "Jess");
        assert!(matches!(
            &f.pending,
            Some(Pending::Thinking { audience: Audience::Only(user), .. }) if user == "Jess"
        ));
        let mut p = Player::new(1.0);
        let mut other = new_feed();
        p.enqueue(steps(&[
            command("Jess", "/gym season end"),
            ephemeral("Jess", "denied"),
        ]));
        p.tick(t0, &mut other, "Adam");
        assert!(other.pending.is_none());
    }
}

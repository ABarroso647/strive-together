use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gym_tracker_bot::sim::Author;

use crate::feed::{BOT_NAME, Feed, Pending, Step};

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
        if let Some(step) = self.staged.take() {
            feed.apply(&step);
        }
        for step in self.queue.drain(..) {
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
        Step::Post {
            invoked: Some(invoked),
            deferred: true,
            ..
        } => (
            2500,
            Some(Pending::Thinking {
                invoked: invoked.clone(),
                only_for: None,
            }),
        ),
        Step::Ephemeral {
            invoked: Some(invoked),
            deferred: true,
            user,
            ..
        } => (
            1500,
            Some(Pending::Thinking {
                invoked: invoked.clone(),
                only_for: Some(user.clone()),
            }),
        ),
        Step::Post {
            invoked: Some(_), ..
        }
        | Step::Ephemeral { .. } => (400, None),
        Step::Post {
            author: Author::Bot,
            post,
            ..
        } => (
            if post.files.is_empty() { 1200 } else { 2000 },
            Some(Pending::Typing(BOT_NAME.to_string())),
        ),
        Step::Post {
            author: Author::User(name),
            ..
        } => (1200, Some(Pending::Typing(name.clone()))),
        Step::Reaction { .. } => (500, None),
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
        _ => 600,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::{Body, steps};
    use chrono::{TimeZone, Utc};
    use gym_tracker_bot::core::{File, Post};
    use gym_tracker_bot::sim::Event;

    fn feed() -> Feed {
        Feed::new(Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap())
    }

    fn image_post(id: usize) -> Event {
        Event::Post {
            id,
            author: Author::Bot,
            post: Post {
                content: "🏁 Wrapped".into(),
                files: vec![File {
                    name: "w.png".into(),
                    bytes: Vec::new(),
                }],
                react_with: Vec::new(),
            },
        }
    }

    #[test]
    fn deferred_reply_thinks_then_follow_up_types() {
        let mut player = Player::new(1.0);
        let mut feed = feed();
        player.enqueue(steps(&[
            Event::Command {
                user: "Adam".into(),
                line: "/gym season end".into(),
            },
            image_post(1),
            image_post(2),
        ]));
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        player.tick(t0, &mut feed, "Adam");
        assert!(matches!(feed.pending, Some(Pending::Thinking { .. })));
        assert!(feed.entries.is_empty());
        player.tick(ms(2499), &mut feed, "Adam");
        assert!(feed.entries.is_empty());
        player.tick(ms(2500), &mut feed, "Adam");
        assert_eq!(feed.entries.len(), 1);
        assert_eq!(feed.pending, None);
        player.tick(ms(3100), &mut feed, "Adam");
        assert_eq!(feed.pending, Some(Pending::Typing(BOT_NAME.into())));
        player.tick(ms(5100), &mut feed, "Adam");
        assert_eq!(feed.entries.len(), 2);
        assert_eq!(player.next_wake(), Some(ms(5700)));
    }

    #[test]
    fn someone_elses_ephemeral_reply_takes_no_time() {
        let mut player = Player::new(1.0);
        let mut feed = feed();
        player.enqueue(steps(&[
            Event::Command {
                user: "Jess".into(),
                line: "/gym goal view".into(),
            },
            Event::Ephemeral {
                user: "Jess".into(),
                text: "Your goal".into(),
            },
            image_post(3),
        ]));
        player.tick(Instant::now(), &mut feed, "Adam");
        assert!(matches!(feed.entries[0].body, Body::Ephemeral { .. }));
        assert_eq!(feed.pending, Some(Pending::Typing(BOT_NAME.into())));
    }

    #[test]
    fn speed_divides_waits() {
        let mut player = Player::new(4.0);
        let mut feed = feed();
        player.enqueue(steps(&[image_post(1)]));
        let t0 = Instant::now();
        player.tick(t0, &mut feed, "Adam");
        assert_eq!(player.next_wake(), Some(t0 + Duration::from_millis(500)));
    }

    #[test]
    fn finish_applies_everything_at_once() {
        let mut player = Player::new(1.0);
        let mut feed = feed();
        player.enqueue(steps(&[image_post(1), image_post(2)]));
        player.tick(Instant::now(), &mut feed, "Adam");
        player.finish(&mut feed);
        assert_eq!(feed.entries.len(), 2);
        assert_eq!(feed.pending, None);
        assert_eq!(player.next_wake(), None);
    }
}

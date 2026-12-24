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
        Step::Reaction(..) => (500, None),
        Step::Reply(invoked, reply) => match (invoked, reply) {
            (Some(inv), reply) if inv.defers() => {
                let delay = if matches!(reply, Reply::Post(..)) {
                    2500
                } else {
                    1500
                };
                (
                    delay,
                    Some(Pending::Thinking(inv.clone(), reply.audience())),
                )
            }
            (Some(_), _) => (400, None),
            (None, Reply::Ephemeral(..)) => (400, None),
            (None, Reply::Post(_, author, post)) => match author {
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
        Step::Reaction(..) => 100,
        Step::Command(_) => 400,
        Step::Reply(..) => 600,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::Audience;
    use crate::fixture::{bot_post, command, ephemeral, feed, files, player, reaction};

    fn pending_tag(feed: &Feed) -> String {
        match &feed.pending {
            None => "none".into(),
            Some(Pending::Typing(name)) => format!("typing:{name}"),
            Some(Pending::Thinking(_, Audience::Everyone)) => "thinking:all".into(),
            Some(Pending::Thinking(_, Audience::Only(user))) => format!("thinking:{user}"),
        }
    }

    fn snapshot(feed: &Feed) -> (usize, String) {
        (feed.entries.len(), pending_tag(feed))
    }

    fn tick_at(player: &mut Player, feed: &mut Feed, t0: Instant, ms: u64, viewer: &str) {
        player.tick(t0 + Duration::from_millis(ms), feed, viewer);
    }

    #[test]
    fn deferred_timeline_and_speed() {
        let t0 = Instant::now();
        let mut f = feed();
        let events = [
            command("Adam", "/gym season end"),
            bot_post(1, "ended", Vec::new()),
            bot_post(2, "w", files(1)),
        ];
        let mut p = player(&events, 1.0);
        p.tick(t0, &mut f, "Adam");
        let cases = [
            (0, 0, "thinking:all"),
            (2499, 0, "thinking:all"),
            (2500, 1, "none"),
            (3100, 1, "typing:Strive Together"),
            (5100, 2, "none"),
        ];
        for (ms, entries, pending) in cases {
            if ms > 0 {
                tick_at(&mut p, &mut f, t0, ms, "Adam");
            }
            assert_eq!(snapshot(&f), (entries, pending.to_string()), "{ms}");
        }
        assert_eq!(p.next_wake(), Some(t0 + Duration::from_millis(5700)));
        let mut speed = feed();
        let mut fast = player(&[bot_post(1, "a", files(1))], 4.0);
        fast.tick(t0, &mut speed, "Adam");
        assert_eq!(fast.next_wake(), Some(t0 + Duration::from_millis(500)));
        fast.finish(&mut speed);
        assert_eq!(snapshot(&speed), (1, "none".into()));
        assert_eq!(fast.next_wake(), None);
    }

    #[test]
    fn reaction_lead_and_ephemeral_visibility() {
        let t0 = Instant::now();
        let mut f = feed();
        let mut p = player(&[reaction("Marco", "🔥", 1, true)], 1.0);
        for (ms, len) in [(0, 0), (499, 0), (500, 1)] {
            tick_at(&mut p, &mut f, t0, ms, "Adam");
            assert_eq!(f.reactions_on(1).len(), len, "{ms}");
        }
        let hidden_events = [
            command("Jess", "/gym goal view"),
            ephemeral("Jess", "goal"),
            bot_post(3, "w", files(1)),
        ];
        let mut hidden = feed();
        player(&hidden_events, 1.0).tick(t0, &mut hidden, "Adam");
        assert_eq!(pending_tag(&hidden), "typing:Strive Together");
        assert!(!hidden.entries[0].visible_to("Adam") && hidden.entries[0].visible_to("Jess"));
        let goal = [command("Jess", "/gym goal view"), ephemeral("Jess", "goal")];
        let mut own = feed();
        let mut op = player(&goal, 1.0);
        for (ms, entries) in [(0, 0), (399, 0), (400, 1)] {
            tick_at(&mut op, &mut own, t0, ms, "Jess");
            assert_eq!(snapshot(&own), (entries, "none".into()), "{ms}");
        }
        let denied = [
            command("Jess", "/gym season end"),
            ephemeral("Jess", "denied"),
        ];
        for (viewer, expected) in [("Jess", "thinking:Jess"), ("Adam", "none")] {
            let mut f = feed();
            player(&denied, 1.0).tick(t0, &mut f, viewer);
            assert_eq!(pending_tag(&f), expected, "{viewer}");
        }
    }
}

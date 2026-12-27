use std::collections::VecDeque;
use std::time::{Duration, Instant};

use gym_tracker_bot::sim::Author;

use crate::feed::{Feed, Pending, Reply, Step};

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
            let (lead, pending) = lead(&step, viewer, &feed.bot.name);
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

fn lead(step: &Step, viewer: &str, bot_name: &str) -> (u64, Option<Pending>) {
    if !step.visible_to(viewer) {
        return (0, None);
    }
    match step {
        Step::Clock(_) | Step::Command(_) | Step::Prompt { .. } | Step::Click { .. } => (0, None),
        Step::Reaction { .. } => (500, None),
        Step::Reply { invoked, reply } => match (invoked, reply) {
            (Some(inv), reply) if inv.deferred.is_some() => {
                let delay = if matches!(reply, Reply::Post { .. }) {
                    2500
                } else {
                    1500
                };
                (
                    delay,
                    Some(Pending::Thinking {
                        invoked: inv.clone(),
                        audience: inv.deferred.clone().unwrap_or_else(|| reply.audience()),
                    }),
                )
            }
            (Some(_), _) => (400, None),
            (None, Reply::Ephemeral { .. } | Reply::Prompt { .. } | Reply::NoResponse { .. }) => {
                (400, None)
            }
            (None, Reply::Post { author, post, .. }) => match author {
                Author::Bot => (
                    if post.files.is_empty() { 1200 } else { 2000 },
                    Some(Pending::Typing(bot_name.to_string())),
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
        Step::Clock(_) | Step::Prompt { .. } | Step::Click { .. } => 0,
        Step::Reaction { .. } => 100,
        Step::Command(_) => 400,
        Step::Reply { .. } => 600,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::Audience;
    use crate::fixture::{
        bot_post, command, deferred_command, ephemeral, feed, files, player, reaction,
    };
    use gym_tracker_bot::core::respond::Visibility;

    fn tag(pending: &Option<Pending>) -> String {
        match pending {
            None => "none".into(),
            Some(Pending::Typing(name)) => format!("typing:{name}"),
            Some(Pending::Thinking {
                audience: Audience::Everyone,
                ..
            }) => "thinking:all".into(),
            Some(Pending::Thinking {
                audience: Audience::Only(user),
                ..
            }) => format!("thinking:{user}"),
        }
    }
    fn snap(feed: &Feed) -> (usize, String) {
        (feed.entries.len(), tag(&feed.pending))
    }

    #[test]
    fn scheduler_reaction_and_visibility_cases() {
        let t0 = Instant::now();
        let mut f = feed();
        let events = [
            deferred_command("Adam", "/gym season end", Visibility::Public),
            bot_post(1, "ended", Vec::new()),
            bot_post(2, "w", files(1)),
        ];
        let mut p = player(&events, 1.0);
        for (ms, entries, pending) in [(0, 0, "thinking:all"), (2500, 1, "none"), (5100, 2, "none")]
        {
            p.tick(t0 + Duration::from_millis(ms), &mut f, "Adam");
            assert_eq!(snap(&f), (entries, pending.to_string()), "{ms}");
        }
        let (mut speed, mut fast) = (feed(), player(&[bot_post(1, "a", files(1))], 4.0));
        fast.tick(t0, &mut speed, "Adam");
        assert_eq!(fast.next_wake(), Some(t0 + Duration::from_millis(500)));
        fast.finish(&mut speed);
        assert_eq!(snap(&speed), (1, "none".into()));
        let mut rf = feed();
        let mut rp = player(&[reaction("Marco", "🔥", 1, true)], 1.0);
        rp.tick(t0, &mut rf, "Adam");
        assert!(rf.reactions_on(1).is_empty());
        rp.tick(t0 + Duration::from_millis(500), &mut rf, "Adam");
        assert_eq!(rf.reactions_on(1).len(), 1);
        let mut nf = feed();
        let mut np = player(
            &[
                deferred_command("Adam", "/gym log push", Visibility::Ephemeral),
                bot_post(1, "logged", Vec::new()),
            ],
            1.0,
        );
        np.tick(t0, &mut nf, "Adam");
        assert_eq!(snap(&nf), (0, "thinking:Adam".into()));
        np.tick(t0 + Duration::from_millis(2500), &mut nf, "Adam");
        assert_eq!(snap(&nf), (1, "none".into()));
        let mut plain = feed();
        let mut pp = player(
            &[
                command("Adam", "/gym season end"),
                bot_post(1, "logged", Vec::new()),
            ],
            1.0,
        );
        pp.tick(t0, &mut plain, "Adam");
        assert_eq!(snap(&plain), (0, "none".into()));
        pp.tick(t0 + Duration::from_millis(400), &mut plain, "Adam");
        assert_eq!(snap(&plain), (1, "none".into()));
        let hidden = [
            command("Jess", "/gym goal view"),
            ephemeral("Jess", "goal"),
            bot_post(3, "w", files(1)),
        ];
        let mut hf = feed();
        player(&hidden, 1.0).tick(t0, &mut hf, "Adam");
        assert_eq!(tag(&hf.pending), "typing:Test Bot");
        let denied = [
            deferred_command("Jess", "/gym season end", Visibility::Ephemeral),
            ephemeral("Jess", "denied"),
        ];
        let mut d = feed();
        player(&denied, 1.0).tick(t0, &mut d, "Jess");
        assert_eq!(tag(&d.pending), "thinking:Jess");
        let mut custom = feed();
        custom.bot.name = "Tester Bot".into();
        let mut cp = player(&[bot_post(1, "a", Vec::new())], 1.0);
        cp.tick(t0, &mut custom, "Adam");
        assert_eq!(tag(&custom.pending), "typing:Tester Bot");
    }
}

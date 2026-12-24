use super::people::Persona;
use super::{Driver, Event, Sim};

fn post_id(events: &[Event]) -> usize {
    events
        .iter()
        .find_map(|event| match event {
            Event::Post { id, .. } => Some(*id),
            _ => None,
        })
        .unwrap_or(0)
}

impl Sim {
    fn run_action(&mut self, by: &Persona, line: &str) -> Vec<Event> {
        let user = by.name().to_string();
        self.run_line(&user, line)
    }

    /// Logs `activity` for `by`, optionally with an attached image; returns the log post id (0 on error).
    pub fn log(&mut self, by: &Persona, activity: &str, image: Option<&str>) -> usize {
        self.log_with(by, activity, &[], image)
    }

    /// Logs `activity` for `by` and up to two tagged friends; returns the log post id (0 on error).
    pub fn log_with(
        &mut self,
        by: &Persona,
        activity: &str,
        others: &[&Persona],
        image: Option<&str>,
    ) -> usize {
        let mut line = format!("/gym log {activity}");
        for (other, label) in others.iter().zip(["user2", "user3"]) {
            line.push_str(&format!(" {label}:{}", other.name()));
        }
        if let Some(image) = image {
            line.push_str(&format!(" image:{image}"));
        }
        post_id(&self.run_action(by, &line))
    }

    /// Backfills `activity` `weeks_ago` weeks back; returns the reply post id (0 on error).
    pub fn log_past(&mut self, by: &Persona, activity: &str, weeks_ago: i32) -> usize {
        let line = format!("/gym log_past {activity} {weeks_ago}");
        post_id(&self.run_action(by, &line))
    }

    /// Adds `emoji` from `by` to `post_id`.
    pub fn react(&mut self, by: &Persona, post_id: usize, emoji: &str) {
        let line = format!("/react {emoji} {post_id}");
        self.run_action(by, &line);
    }

    /// Removes `emoji` from `by` on `post_id`.
    pub fn unreact(&mut self, by: &Persona, post_id: usize, emoji: &str) {
        let line = format!("/unreact {emoji} {post_id}");
        self.run_action(by, &line);
    }

    /// Moves the clock with `/time <arg>`.
    pub fn time(&mut self, by: &Persona, arg: &str) {
        let line = format!("/time {arg}");
        self.run_action(by, &line);
    }

    /// Starts a new season as `by` (admin only).
    pub fn season_new(&mut self, by: &Persona) {
        self.run_action(by, "/gym season new");
    }

    /// Ends the current season as `by` (admin only).
    pub fn season_end(&mut self, by: &Persona) {
        self.run_action(by, "/gym season end");
    }

    /// Lists seasons.
    pub fn season_list(&mut self, by: &Persona) {
        self.run_action(by, "/gym season list");
    }
}

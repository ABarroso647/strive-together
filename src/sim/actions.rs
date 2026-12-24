use super::people::Persona;
use super::{Driver, Event, Sim};

fn post_id(events: &[Event]) -> Option<usize> {
    events.iter().find_map(|event| match event {
        Event::Post { id, .. } => Some(*id),
        _ => None,
    })
}

impl Sim {
    fn run_action(&mut self, by: &Persona, line: &str) -> Vec<Event> {
        let user = by.name().to_string();
        self.run_line(&user, line)
    }

    pub fn log(&mut self, by: &Persona, activity: &str, image: Option<&str>) -> Option<usize> {
        self.log_with(by, activity, &[], image)
    }

    pub fn log_with(
        &mut self,
        by: &Persona,
        activity: &str,
        others: &[&Persona],
        image: Option<&str>,
    ) -> Option<usize> {
        let mut line = format!("/gym log {activity}");
        for (other, label) in others.iter().zip(["user2", "user3"]) {
            line.push_str(&format!(" {label}:{}", other.name()));
        }
        if let Some(image) = image {
            line.push_str(&format!(" image:{image}"));
        }
        post_id(&self.run_action(by, &line))
    }

    pub fn log_past(&mut self, by: &Persona, activity: &str, weeks_ago: i32) -> Option<usize> {
        let line = format!("/gym log_past {activity} {weeks_ago}");
        post_id(&self.run_action(by, &line))
    }

    pub fn react(&mut self, by: &Persona, post_id: usize, emoji: &str) {
        self.run_action(by, &format!("/react {emoji} {post_id}"));
    }

    pub fn unreact(&mut self, by: &Persona, post_id: usize, emoji: &str) {
        self.run_action(by, &format!("/unreact {emoji} {post_id}"));
    }

    pub fn time(&mut self, by: &Persona, arg: &str) {
        self.run_action(by, &format!("/time {arg}"));
    }

    pub fn season_new(&mut self, by: &Persona) {
        self.run_action(by, "/gym season new");
    }

    pub fn season_end(&mut self, by: &Persona) {
        self.run_action(by, "/gym season end");
    }

    pub fn season_list(&mut self, by: &Persona) {
        self.run_action(by, "/gym season list");
    }
}

use super::people::Persona;
use super::{Driver, Event, Sim};
use crate::core::vote::VOTE_EMOJIS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vote {
    Yes,
    No,
}

fn first_post(events: &[Event]) -> Option<usize> {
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
        first_post(&self.run_action(by, &line))
    }

    pub fn log_past(&mut self, by: &Persona, activity: &str, weeks_ago: i32) -> Option<usize> {
        let line = format!("/gym log_past {activity} {weeks_ago}");
        first_post(&self.run_action(by, &line))
    }

    pub fn react(&mut self, by: &Persona, post_id: usize, emoji: &str) {
        self.run_action(by, &format!("/react {emoji} {post_id}"));
    }

    pub fn vote(&mut self, by: &Persona, post_id: usize, vote: Vote) {
        let emoji = match vote {
            Vote::Yes => VOTE_EMOJIS[0],
            Vote::No => VOTE_EMOJIS[1],
        };
        self.react(by, post_id, emoji);
    }

    pub fn dispute(&mut self, by: &Persona, post_id: usize) -> Option<usize> {
        first_post(&self.run_action(by, &format!("/gym dispute {post_id}")))
    }

    /// Opens the confirmation prompt and returns its id; the vote posts after a `click`.
    pub fn loa_request(
        &mut self,
        by: &Persona,
        weeks: i32,
        start_date: Option<&str>,
    ) -> Option<usize> {
        let mut line = format!("/gym loa request {weeks}");
        if let Some(date) = start_date {
            line.push_str(&format!(" {date}"));
        }
        self.run_action(by, &line)
            .iter()
            .find_map(|event| match event {
                Event::Prompt { id, .. } => Some(*id),
                _ => None,
            })
    }

    /// Clicks the button labelled `label` on `by`'s latest open prompt; returns the first new post.
    pub fn click(&mut self, by: &Persona, label: &str) -> Option<usize> {
        first_post(&self.run_action(by, &format!("/click {label}")))
    }

    pub fn unreact(&mut self, by: &Persona, post_id: usize, emoji: &str) {
        self.run_action(by, &format!("/unreact {emoji} {post_id}"));
    }

    pub fn time(&mut self, by: &Persona, arg: &str) {
        self.run_action(by, &format!("/time {arg}"));
    }

    /// Starts a new season as `by` (admin only), counting the current week when `include_current_week`.
    pub fn season_new(&mut self, by: &Persona, include_current_week: bool) {
        let line = format!("/gym season new include_current_week:{include_current_week}");
        self.run_action(by, &line);
    }

    /// Ends the current season as `by` (admin only), counting the current week when `include_current_week`.
    pub fn season_end(&mut self, by: &Persona, include_current_week: bool) {
        let line = format!("/gym season end include_current_week:{include_current_week}");
        self.run_action(by, &line);
    }

    pub fn season_list(&mut self, by: &Persona) {
        self.run_action(by, "/gym season list");
    }
}

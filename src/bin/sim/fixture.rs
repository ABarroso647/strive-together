use chrono::{DateTime, TimeZone, Utc};
use gym_tracker_bot::core::{File, Post};
use gym_tracker_bot::sim::{Author, Driver, Event};

use crate::media::tests::gif;

const USERS: [&str; 3] = ["Adam", "Marco", "Jess"];

pub struct Fixture {
    history: Vec<Event>,
    now: DateTime<Utc>,
    next_id: usize,
}

pub fn png(width: u32, height: u32) -> Vec<u8> {
    gym_tracker_bot::images::render_svg_to_png(
        &format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect x="10" y="10" width="{}" height="{}" fill="#f5c542"/><text x="20" y="40" font-size="20" fill="#ffffff">Szn 3 Wrapped</text></svg>"##,
            width - 20,
            height - 20
        ),
        width,
        height,
    )
    .unwrap()
}

fn bot(id: usize, content: &str, files: Vec<File>) -> Event {
    Event::Post {
        id,
        author: Author::Bot,
        post: Post {
            content: content.to_string(),
            files,
            react_with: Vec::new(),
        },
    }
}

fn fire(user: &str, post_id: usize) -> Event {
    Event::Reaction {
        user: user.to_string(),
        emoji: "🔥".to_string(),
        post_id,
        added: true,
    }
}

impl Fixture {
    pub fn new() -> Self {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();
        let history = vec![
            Event::Clock(now),
            Event::Command {
                user: "Adam".into(),
                line: "/gym season end include_current_week:false".into(),
            },
            bot(
                1,
                "**Szn 3** has ended. Congrats <@3>, here's the wrapped 👇",
                Vec::new(),
            ),
            bot(
                2,
                "🏁 **Szn 3 Wrapped**",
                vec![File {
                    name: "wrapped.png".into(),
                    bytes: png(600, 300),
                }],
            ),
            bot(
                3,
                "📈 **Who led, week by week**",
                vec![File {
                    name: "race.gif".into(),
                    bytes: gif(400, 200, &[(0, 70), (120, 70), (240, 70)]),
                }],
            ),
            fire("Marco", 2),
            fire("Jess", 2),
            Event::Command {
                user: "Jess".into(),
                line: "/gym goal view".into(),
            },
            Event::Ephemeral {
                user: "Jess".into(),
                text: "Your goal is **4** workouts/week".into(),
            },
        ];
        Self {
            history,
            now,
            next_id: 4,
        }
    }
}

impl Driver for Fixture {
    fn users(&self) -> Vec<String> {
        USERS.iter().map(|u| u.to_string()).collect()
    }

    fn now(&self) -> DateTime<Utc> {
        self.now
    }

    fn history(&self) -> &[Event] {
        &self.history
    }

    fn mention(&self, id: u64) -> Option<String> {
        match id {
            1..=3 => Some(USERS[id as usize - 1].to_string()),
            99 => Some("gym-tracker".to_string()),
            _ => None,
        }
    }

    fn run_line(&mut self, user: &str, line: &str) -> Vec<Event> {
        let command = Event::Command {
            user: user.to_string(),
            line: line.to_string(),
        };
        let reply = if matches!(line, "/gym ping" | "/gym season end") {
            let id = self.next_id;
            self.next_id += 1;
            let mention = USERS.iter().position(|u| *u == user).map_or(0, |i| i + 1);
            bot(
                id,
                &format!("Pong for <@{mention}>"),
                vec![File {
                    name: "pong.png".into(),
                    bytes: png(200, 100),
                }],
            )
        } else {
            Event::Ephemeral {
                user: user.to_string(),
                text: format!("Unknown command `{line}`"),
            }
        };
        let events = vec![command, reply];
        self.history.extend(events.iter().cloned());
        events
    }
}

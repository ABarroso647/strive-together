use std::time::Instant;

use chrono::{DateTime, TimeZone, Utc};
use gym_tracker_bot::core::{File, Post};
use gym_tracker_bot::sim::{Author, Driver, Event};
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, Rgba, RgbaImage};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event as TermEvent, KeyCode, KeyEvent};
use ratatui_image::picker::{Picker, ProtocolType};
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::feed::Feed;
use crate::images::Images;

const USERS: [&str; 3] = ["Adam", "Marco", "Jess"];

pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap()
}

pub fn at(minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 20, 12, minute, 0).unwrap()
}

pub fn feed() -> Feed {
    Feed::new(now())
}

pub fn command(user: &str, line: &str) -> Event {
    Event::Command {
        user: user.into(),
        line: line.into(),
    }
}

pub fn ephemeral(user: &str, text: &str) -> Event {
    Event::Ephemeral {
        user: user.into(),
        text: text.into(),
    }
}

pub fn clock(at: DateTime<Utc>) -> Event {
    Event::Clock(at)
}

pub fn reaction(user: &str, emoji: &str, post_id: usize, added: bool) -> Event {
    Event::Reaction {
        user: user.into(),
        emoji: emoji.into(),
        post_id,
        added,
    }
}

pub fn png(width: u32, height: u32) -> Vec<u8> {
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect width="{width}" height="{height}" fill="#f5c542"/></svg>"##
    );
    gym_tracker_bot::images::render_svg_to_png(&svg, width, height).unwrap()
}

pub fn files(count: usize) -> Vec<File> {
    (0..count)
        .map(|i| File {
            name: format!("{i}.png"),
            bytes: Vec::new(),
        })
        .collect()
}

pub fn post(content: &str, files: Vec<File>) -> Post {
    Post {
        content: content.into(),
        files,
        react_with: Vec::new(),
    }
}

pub fn bot_post(id: usize, content: &str, files: Vec<File>) -> Event {
    Event::Post {
        id,
        author: Author::Bot,
        post: post(content, files),
    }
}

pub fn gif(width: u32, height: u32, frames: &[(u8, u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = GifEncoder::new(&mut bytes);
    encoder.set_repeat(Repeat::Infinite).unwrap();
    for &(shade, ms) in frames {
        let buffer = RgbaImage::from_pixel(width, height, Rgba([shade, 0, 255 - shade, 255]));
        encoder
            .encode_frame(Frame::from_parts(
                buffer,
                0,
                0,
                Delay::from_numer_denom_ms(ms, 1),
            ))
            .unwrap();
    }
    drop(encoder);
    bytes
}

pub fn app(all: bool) -> App {
    app_with(ProtocolType::Halfblocks, all)
}

pub fn app_with(protocol: ProtocolType, all: bool) -> App {
    let mut picker = Picker::halfblocks();
    picker.set_protocol_type(protocol);
    App::new(Box::new(Fixture::new()), Images::new(picker), 1.0, all)
}

pub fn screen(app: &mut App, now: Instant) -> String {
    screen_at(app, 100, 60, now)
}

pub fn screen_at(app: &mut App, width: u16, height: u16, now: Instant) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| app.draw(frame, now)).unwrap();
    let buffer = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        let mut x = 0;
        while x < buffer.area.width {
            let symbol = buffer[(x, y)].symbol();
            text.push_str(symbol);
            x += symbol.width().max(1) as u16;
        }
        text.push('\n');
    }
    text
}

pub fn term_key(code: KeyCode) -> TermEvent {
    TermEvent::Key(KeyEvent::from(code))
}

pub fn type_line(app: &mut App, line: &str) {
    for c in line.chars() {
        app.handle(term_key(KeyCode::Char(c)));
    }
    app.handle(term_key(KeyCode::Enter));
}

pub struct Fixture {
    history: Vec<Event>,
    now: DateTime<Utc>,
    next_id: usize,
}

impl Fixture {
    pub fn new() -> Self {
        let now = now();
        let history = vec![
            Event::Clock(now),
            command("Adam", "/gym season end include_current_week:false"),
            bot_post(
                1,
                "**Szn 3** has ended. Congrats <@3>, here's the wrapped 👇",
                Vec::new(),
            ),
            bot_post(2, "🏁 **Szn 3 Wrapped**", Vec::new()),
            Event::Reaction {
                user: "Marco".into(),
                emoji: "🔥".into(),
                post_id: 2,
                added: true,
            },
            Event::Reaction {
                user: "Jess".into(),
                emoji: "🔥".into(),
                post_id: 2,
                added: true,
            },
            command("Jess", "/gym goal view"),
            ephemeral("Jess", "Your goal is **4** workouts/week"),
        ];
        Self {
            history,
            now,
            next_id: 3,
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
        let reply = if line == "/gym season end" {
            let id = self.next_id;
            self.next_id += 1;
            let target = USERS.iter().position(|u| *u == user).map_or(0, |i| i + 1);
            let mention = gym_tracker_bot::util::mention::mention(target as u64);
            bot_post(id, &format!("Pong for {mention}"), Vec::new())
        } else {
            ephemeral(user, &format!("Unknown command `{line}`"))
        };
        let events = vec![command(user, line), reply];
        self.history.extend(events.iter().cloned());
        events
    }
}

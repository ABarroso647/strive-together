use std::time::Instant;

use chrono::{DateTime, TimeZone, Utc};
use gym_tracker_bot::core::respond::{Button, Visibility};
use gym_tracker_bot::core::{File, Post};
use gym_tracker_bot::sim::{Author, Driver, Event};
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, Rgba, RgbaImage};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyModifiers};
use ratatui_image::picker::{Picker, ProtocolType};
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::feed::{self, Audience, Body, Bot, Entry, Feed, Invocation, Pending, Reply};
use crate::images::Images;
use crate::layout::{self, Block, Ctx};
use crate::player::Player;
use crate::tz::Zone;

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
        deferred: None,
    }
}

pub fn deferred_command(user: &str, line: &str, visibility: Visibility) -> Event {
    Event::Command {
        user: user.into(),
        line: line.into(),
        deferred: Some(visibility),
    }
}

pub fn no_response(user: &str) -> Event {
    Event::NoResponse { user: user.into() }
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

pub fn prompt_event(id: usize, user: &str, text: &str, buttons: Vec<Button>) -> Event {
    Event::Prompt {
        id,
        user: user.into(),
        text: text.into(),
        buttons,
    }
}

pub fn click_event(user: &str, prompt: usize, label: &str) -> Event {
    Event::Click {
        user: user.into(),
        prompt,
        label: label.into(),
    }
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

pub fn file(name: &str, bytes: Vec<u8>) -> File {
    File::attachment(name, bytes)
}

pub fn link_preview(name: &str, bytes: Vec<u8>) -> File {
    File::link_preview(name, bytes)
}

pub fn files(count: usize) -> Vec<File> {
    (0..count)
        .map(|i| File::attachment(format!("{i}.png"), Vec::new()))
        .collect()
}

pub fn post(content: &str, files: Vec<File>) -> Post {
    Post {
        content: content.into(),
        files,
        react_with: Vec::new(),
    }
}

pub fn invocation(line: &str) -> Invocation {
    Invocation {
        user: "Adam".into(),
        line: line.into(),
        deferred: None,
    }
}

pub fn post_reply(id: usize, author: Author, content: &str) -> Reply {
    Reply::Post {
        id,
        author,
        post: post(content, Vec::new()),
    }
}

pub fn ephemeral_reply(user: &str, text: &str) -> Reply {
    Reply::Ephemeral {
        user: user.into(),
        text: text.into(),
    }
}

pub fn entry(at: DateTime<Utc>, body: Body) -> Entry {
    Entry { at, body }
}

pub fn reply_entry(minute: u32, invoked: Option<&str>, reply: Reply) -> Entry {
    entry(
        at(minute),
        Body::Reply {
            invoked: invoked.map(invocation),
            reply,
        },
    )
}

pub fn command_entry(minute: u32, line: &str) -> Entry {
    entry(at(minute), Body::Command(invocation(line)))
}

pub fn ephemeral_entry(minute: u32, user: &str, text: &str) -> Entry {
    reply_entry(minute, None, ephemeral_reply(user, text))
}

pub fn post_event(id: usize, author: Author, post: Post) -> Event {
    Event::Post { id, author, post }
}

pub fn thinking(invoked: Invocation, audience: Audience) -> Pending {
    Pending::Thinking { invoked, audience }
}

pub fn bot_post(id: usize, content: &str, files: Vec<File>) -> Event {
    Event::Post {
        id,
        author: Author::Bot,
        post: post(content, files),
    }
}

pub fn apply(feed: &mut Feed, events: &[Event]) {
    for step in feed::steps(events) {
        feed.apply(&step);
    }
}

pub fn decode_parts(parts: &[&[u8]]) -> Vec<TermEvent> {
    let mut decoder = crate::detect::Decoder::default();
    let mut out = Vec::new();
    for part in parts {
        out.extend(decoder.feed(part));
    }
    out.extend(decoder.flush());
    out
}

pub fn player(events: &[Event], speed: f64) -> Player {
    let mut player = Player::new(speed);
    player.enqueue(feed::steps(events));
    player
}

pub fn feed_with(events: &[Event]) -> Feed {
    let mut feed = feed();
    apply(&mut feed, events);
    feed
}

pub fn layout_blocks(
    feed: &Feed,
    viewer: &str,
    width: u16,
    image: Option<(u32, u32)>,
) -> Vec<Block> {
    layout_of(feed, viewer, width, image).blocks
}

pub fn layout_of(
    feed: &Feed,
    viewer: &str,
    width: u16,
    image: Option<(u32, u32)>,
) -> layout::Layout {
    let resolve = |id: u64| (id == 7).then(|| "Jess".to_string());
    let image_size = move |_: (usize, usize)| image;
    let ctx = Ctx {
        viewer,
        width,
        resolve: &resolve,
        image_size: &image_size,
        font: (10, 20),
        tick: 0,
        tz: Zone::Utc,
        max_content: layout::DESKTOP_CONTENT,
        debug_ids: false,
    };
    layout::layout(feed, &ctx)
}

pub fn layout_texts(
    feed: &Feed,
    viewer: &str,
    width: u16,
    image: Option<(u32, u32)>,
) -> Vec<String> {
    layout_blocks(feed, viewer, width, image)
        .iter()
        .map(|block| match block {
            Block::Text(line) => line.to_string().trim_end().to_string(),
            Block::Image { cols, rows, .. } => format!("[image {cols}x{rows}]"),
        })
        .collect()
}

pub fn gif(width: u32, height: u32, frames: &[(u8, u32)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = GifEncoder::new(&mut bytes);
    encoder.set_repeat(Repeat::Infinite).unwrap();
    for &(shade, ms) in frames {
        let buffer = RgbaImage::from_pixel(width, height, Rgba([shade, 0, 255 - shade, 255]));
        let frame = Frame::from_parts(buffer, 0, 0, Delay::from_numer_denom_ms(ms, 1));
        encoder.encode_frame(frame).unwrap();
    }
    drop(encoder);
    bytes
}

pub fn app(all: bool) -> App {
    app_with(ProtocolType::Halfblocks, all)
}

pub fn app_with(protocol: ProtocolType, all: bool) -> App {
    app_with_bot(protocol, all, Bot::default())
}

pub fn app_with_bot(protocol: ProtocolType, all: bool, bot: Bot) -> App {
    let mut picker = Picker::halfblocks();
    picker.set_protocol_type(protocol);
    App::new(Box::new(Fixture::new()), Images::new(picker), 1.0, all, bot)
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

pub fn ctrl_key(c: char) -> TermEvent {
    TermEvent::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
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
            deferred_command(
                "Adam",
                "/gym season end include_current_week:false",
                Visibility::Public,
            ),
            bot_post(
                1,
                "**Szn 3** has ended. Congrats <@3>, here's the wrapped 👇",
                Vec::new(),
            ),
            bot_post(2, "🏁 **Szn 3 Wrapped**", Vec::new()),
            reaction("Marco", "🔥", 2, true),
            reaction("Jess", "🔥", 2, true),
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
        let ran = if line == "/gym season end" {
            deferred_command(user, line, Visibility::Public)
        } else {
            command(user, line)
        };
        let events = vec![ran, reply];
        self.history.extend(events.iter().cloned());
        events
    }
}

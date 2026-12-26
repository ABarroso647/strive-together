use std::path::PathBuf;
use std::time::{Duration, Instant};

use gym_tracker_bot::sim::{Driver, Event};
use ratatui::Frame;
use ratatui::crossterm::event::{
    Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use ratatui::layout::{Constraint, Layout, Position, Rect, Size};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block as Fill, Widget};
use ratatui_image::picker::ProtocolType;
use ratatui_image::sliced::{SignedPosition, SlicedImage};
use unicode_width::UnicodeWidthChar;

use crate::feed::{Bot, Feed, Pending, steps};
use crate::images::Images;
use crate::layout::{self, AvatarPlacement, Block, ButtonPlacement, Ctx, GUTTER};
use crate::palette;
use crate::player::Player;
use crate::shot::{self, Capture, Placed, ShotButton};
use crate::tz::Zone;

/// Destination cells and visible source slice after clipping to the feed viewport.
/// Mirrors the geometry `ratatui_image::sliced::SlicedImage` uses when it renders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageSlice {
    pub col: u16,
    pub row: u16,
    pub cols: u16,
    pub rows: u16,
    pub skip_rows: u16,
    pub full_cols: u16,
    pub full_rows: u16,
}

/// Header, header rule, feed, typing line and composer, top to bottom.
fn screen_areas(area: Rect) -> [Rect; 5] {
    Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(3),
    ])
    .areas(area)
}

pub fn place_image(size: Size, position: SignedPosition, area: Rect) -> Option<ImageSlice> {
    if area.width == 0 || area.height == 0 || position.x < 0 {
        return None;
    }
    let top = position.y;
    let bottom = position.y + size.height as i16;
    if top >= area.height as i16 || bottom <= 0 {
        return None;
    }
    let x = position.x as u16;
    if x >= area.width {
        return None;
    }
    let skip_rows = (-top).max(0) as u16;
    let drop_rows = (bottom - area.height as i16).max(0) as u16;
    let cols = (x + size.width).min(area.width) - x;
    let rows = size.height.saturating_sub(skip_rows + drop_rows);
    (cols > 0 && rows > 0).then_some(ImageSlice {
        col: area.x + x,
        row: area.y + top.max(0) as u16,
        cols,
        rows,
        skip_rows,
        full_cols: size.width,
        full_rows: size.height,
    })
}

const CHANNEL: &str = "gym-tracker";

pub fn placeholder() -> String {
    format!("Message #{CHANNEL}")
}

pub const HINT: &str = "Tab switch user · PgUp/PgDn scroll · q quit";
pub const SAVED_PREFIX: &str = "Saved ";
const MARGIN: u16 = 2;
const DOTS_EVERY: Duration = Duration::from_millis(400);

/// `layout` redraws the block list; `moved` also clears for protocols whose pixels persist.
#[derive(Default)]
struct Dirty {
    layout: bool,
    moved: bool,
}

pub struct App {
    driver: Box<dyn Driver>,
    viewer: String,
    feed: Feed,
    player: Player,
    images: Images,
    input: String,
    status: Option<String>,
    scroll: u16,
    blocks: Vec<Block>,
    avatars: Vec<AvatarPlacement>,
    buttons: Vec<ButtonPlacement>,
    layout_width: u16,
    dirty: Dirty,
    tick: usize,
    next_dots: Instant,
    next_frame: Option<Instant>,
    view_height: u16,
    last_top: Option<u16>,
    name: String,
    shot_seq: usize,
    shot_dir: PathBuf,
    save_requested: bool,
    status_until: Option<Instant>,
    screen: (u16, u16),
    pub quit: bool,
    tz: Zone,
    mobile: bool,
    debug_ids: bool,
}

impl App {
    pub fn new(driver: Box<dyn Driver>, images: Images, speed: f64, all: bool, bot: Bot) -> Self {
        let history = driver.history();
        let start = history
            .iter()
            .find_map(|event| match event {
                Event::Clock(at) => Some(*at),
                _ => None,
            })
            .unwrap_or_else(|| driver.now());
        let mut feed = Feed::new(start);
        feed.bot = bot;
        let mut player = Player::new(speed);
        player.enqueue(steps(history));
        player.enqueue(steps(&[Event::Clock(driver.now())]));
        if all {
            player.finish(&mut feed);
        }
        let viewer = driver.users().into_iter().next().unwrap_or_default();
        Self {
            driver,
            viewer,
            feed,
            player,
            images,
            input: String::new(),
            status: None,
            scroll: 0,
            blocks: Vec::new(),
            avatars: Vec::new(),
            buttons: Vec::new(),
            layout_width: 0,
            dirty: Dirty {
                layout: true,
                moved: false,
            },
            tick: 0,
            next_dots: Instant::now() + DOTS_EVERY,
            next_frame: None,
            view_height: 0,
            last_top: None,
            name: "scenario".into(),
            shot_seq: 1,
            shot_dir: PathBuf::from("sim-shots"),
            save_requested: false,
            status_until: None,
            screen: (0, 0),
            quit: false,
            tz: Zone::Utc,
            mobile: false,
            debug_ids: false,
        }
    }

    pub fn with_mobile(mut self, mobile: bool) -> Self {
        self.mobile = mobile;
        self
    }

    pub fn with_tz(mut self, tz: Zone) -> Self {
        self.tz = tz;
        self
    }

    pub fn with_debug_ids(mut self, debug_ids: bool) -> Self {
        self.debug_ids = debug_ids;
        self
    }

    pub fn with_name(mut self, name: &str) -> Self {
        self.name = name.to_string();
        self
    }

    /// Views the channel as `viewer` (one of the driver's users) instead of the first user.
    pub fn with_viewer(mut self, viewer: Option<&str>) -> Result<Self, String> {
        let Some(viewer) = viewer else {
            return Ok(self);
        };
        let users = self.driver.users();
        if !users.iter().any(|user| user == viewer) {
            return Err(format!(
                "--as: unknown user {viewer}; one of: {}",
                users.join(", ")
            ));
        }
        self.viewer = viewer.to_string();
        self.dirty.layout = true;
        Ok(self)
    }

    pub fn protocol_type(&self) -> ProtocolType {
        self.images.protocol_type()
    }

    fn touched(&mut self) {
        self.dirty.layout = true;
        self.dirty.moved = true;
    }

    pub fn update(&mut self, now: Instant) {
        if self.player.tick(now, &mut self.feed, &self.viewer) {
            self.touched();
        }
        if self.save_requested {
            self.save_requested = false;
            let (width, height) = self.screen;
            if width > 0 && height > 0 {
                let capture = self.capture(width, height, now);
                let path = self
                    .shot_dir
                    .join(format!("{}-{}.png", self.name, self.shot_seq));
                self.status = Some(match shot::write_png(&capture, &path) {
                    Ok(()) => {
                        self.shot_seq += 1;
                        format!("{SAVED_PREFIX}{}", path.display())
                    }
                    Err(error) => format!("Save failed: {error}"),
                });
                self.status_until = Some(now + Duration::from_secs(3));
                self.dirty.layout = true;
                self.dirty.moved = true;
            }
        }
        if let Some(until) = self.status_until
            && now >= until
        {
            self.status = None;
            self.status_until = None;
            self.dirty.layout = true;
        }
        if now >= self.next_dots {
            self.tick += 1;
            self.next_dots = now + DOTS_EVERY;
            if matches!(self.feed.pending, Some(Pending::Thinking { .. })) {
                self.dirty.layout = true;
            }
        }
    }

    pub fn next_wake(&self) -> Instant {
        [
            self.player.next_wake(),
            self.next_frame,
            self.status_until,
            Some(self.next_dots),
        ]
        .into_iter()
        .flatten()
        .min()
        .unwrap_or(self.next_dots)
    }

    /// Sixel and iTerm2 pixels stay on screen until overwritten, so a moved image needs a full clear.
    pub fn needs_clear(&mut self) -> bool {
        let clears = matches!(
            self.images.protocol_type(),
            ProtocolType::Sixel | ProtocolType::Iterm2
        );
        let clear = self.last_top.is_some() && clears && self.dirty.moved;
        self.dirty.moved = false;
        clear
    }

    pub fn handle(&mut self, event: TermEvent) {
        match event {
            TermEvent::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
            TermEvent::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll_by(3),
                MouseEventKind::ScrollDown => self.scroll_by(-3),
                _ => {}
            },
            TermEvent::Resize(..) => self.touched(),
            _ => {}
        }
    }

    fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.view_height.saturating_sub(2).max(1) as i32;
        match key.code {
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Char('s') if ctrl => self.save_requested = true,
            KeyCode::Char('q') if self.input.is_empty() => self.quit = true,
            KeyCode::Char(c) if !ctrl => self.input.push(c),
            KeyCode::Backspace => {
                self.input.pop();
            }
            KeyCode::Esc => self.input.clear(),
            KeyCode::Enter => self.submit(),
            KeyCode::Tab => self.cycle_viewer(),
            KeyCode::PageUp => self.scroll_by(page),
            KeyCode::PageDown => self.scroll_by(-page),
            KeyCode::Up => self.scroll_by(1),
            KeyCode::Down => self.scroll_by(-1),
            KeyCode::Home => self.scroll_by(i32::from(u16::MAX)),
            KeyCode::End => self.scroll_by(-i32::from(u16::MAX)),
            _ => {}
        }
    }

    fn scroll_by(&mut self, rows: i32) {
        self.scroll = (i32::from(self.scroll) + rows).clamp(0, i32::from(u16::MAX)) as u16;
        self.touched();
    }

    fn cycle_viewer(&mut self) {
        let users = self.driver.users();
        if let Some(index) = users.iter().position(|u| *u == self.viewer) {
            self.set_viewer(users[(index + 1) % users.len()].clone());
        }
    }

    fn set_viewer(&mut self, viewer: String) {
        self.status = Some(format!("Now acting as {viewer}"));
        self.viewer = viewer;
        self.touched();
    }

    fn submit(&mut self) {
        let input = std::mem::take(&mut self.input);
        let line = input.trim();
        if line.is_empty() {
            return;
        }
        let switch = line.strip_prefix("/as ").or((line == "/as").then_some(""));
        if let Some(name) = switch {
            let users = self.driver.users();
            match users.iter().find(|u| u.eq_ignore_ascii_case(name.trim())) {
                Some(user) => self.set_viewer(user.clone()),
                None => {
                    self.status = Some(format!(
                        "No user \"{}\". Users: {}",
                        name.trim(),
                        users.join(", ")
                    ))
                }
            }
            return;
        }
        self.status = None;
        let events = self.driver.run_line(&self.viewer, line);
        self.player.enqueue(steps(&events));
        self.scroll = 0;
        self.touched();
    }

    pub fn draw(&mut self, frame: &mut Frame, now: Instant) {
        self.draw_with(frame, now, None);
    }

    pub fn capture(&mut self, width: u16, height: u16, now: Instant) -> Capture {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
                .expect("test backend");
        let mut placed = Placed::default();
        terminal
            .draw(|frame| self.draw_with(frame, now, Some(&mut placed)))
            .expect("capture draws");
        Capture::from_buffer(terminal.backend().buffer(), placed)
    }

    /// One capture per screen, from the top of the feed down to the latest message.
    pub fn capture_pages(&mut self, width: u16, height: u16, now: Instant) -> Vec<Capture> {
        self.captures_at(width, height, now, |max_scroll, body| {
            let mut scrolls: Vec<u16> = (0..=max_scroll).rev().step_by(body.into()).collect();
            if scrolls.last() != Some(&0) {
                scrolls.push(0);
            }
            scrolls
        })
    }

    /// At most `max_frames` evenly spaced captures from the top of the feed to the bottom.
    pub fn capture_gif_frames(
        &mut self,
        width: u16,
        height: u16,
        now: Instant,
        max_frames: u16,
    ) -> Vec<Capture> {
        self.captures_at(width, height, now, |max_scroll, _| {
            let gaps = u32::from(max_frames.max(1) - 1);
            let mut scrolls: Vec<u16> = (0..=gaps)
                .rev()
                .map(|i| (u32::from(max_scroll) * i / gaps.max(1)) as u16)
                .collect();
            scrolls.dedup();
            scrolls
        })
    }

    /// Captures at each scroll offset `scrolls(max_scroll, feed_height)` picks.
    fn captures_at(
        &mut self,
        width: u16,
        height: u16,
        now: Instant,
        scrolls: impl FnOnce(u16, u16) -> Vec<u16>,
    ) -> Vec<Capture> {
        let feed = screen_areas(Rect::new(0, 0, width, height))[2];
        self.relayout(feed.width);
        let max_scroll = self.total_height().saturating_sub(feed.height);
        let captures = scrolls(max_scroll, feed.height.max(1))
            .into_iter()
            .map(|scroll| {
                self.scroll = scroll;
                self.capture(width, height, now)
            })
            .collect();
        self.scroll = 0;
        captures
    }

    fn draw_with(&mut self, frame: &mut Frame, now: Instant, shots: Option<&mut Placed>) {
        let area = frame.area();
        self.screen = (area.width, area.height);
        Fill::default()
            .style(palette::fg(palette::TEXT).bg(palette::BG))
            .render(area, frame.buffer_mut());
        let [header, rule, body, typing, input] = screen_areas(area);
        self.draw_header(frame, header);
        frame.buffer_mut().set_string(
            rule.x,
            rule.y,
            "▔".repeat(rule.width as usize),
            palette::fg(palette::HEADER_BORDER),
        );
        self.draw_feed(frame, body, now, shots);
        self.draw_typing(frame, typing);
        self.draw_input(frame, input);
    }

    fn relayout(&mut self, width: u16) {
        if !self.dirty.layout && width == self.layout_width {
            return;
        }
        self.dirty.layout = false;
        self.images.load(&self.feed);
        let rendered = layout::layout(
            &self.feed,
            &Ctx {
                viewer: &self.viewer,
                width,
                resolve: &|id| self.driver.mention(id),
                image_size: &|key| self.images.size(key),
                font: self.images.font(),
                tick: self.tick,
                tz: self.tz,
                max_content: if self.mobile {
                    layout::MOBILE_CONTENT
                } else {
                    layout::DESKTOP_CONTENT
                },
                debug_ids: self.debug_ids,
            },
        );
        self.blocks = rendered.blocks;
        self.avatars = rendered.avatars;
        self.buttons = rendered.buttons;
        for placement in &self.avatars {
            self.images.load_avatar(&placement.key);
        }
        self.layout_width = width;
    }

    fn draw_feed(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        now: Instant,
        mut shots: Option<&mut Placed>,
    ) {
        let previous_total = self.total_height();
        self.relayout(area.width);
        let total = self.total_height();
        if self.scroll > 0 {
            self.scroll = self
                .scroll
                .saturating_add(total.saturating_sub(previous_total));
        }
        self.view_height = area.height;
        self.scroll = self.scroll.min(total.saturating_sub(area.height));
        let top = total.saturating_sub(area.height + self.scroll);
        let mut y = area.height.saturating_sub(total) as i32 - i32::from(top);
        let base_y = y;
        self.last_top = Some(top);
        self.next_frame = None;
        for block in &self.blocks {
            let height = i32::from(block.height());
            if y + height > 0 && y < i32::from(area.height) {
                match block {
                    Block::Text(line) => {
                        frame
                            .buffer_mut()
                            .set_line(area.x, area.y + y as u16, line, area.width);
                    }
                    Block::Image {
                        key,
                        gutter,
                        cols,
                        rows,
                    } => {
                        if area.width <= GUTTER + 1 {
                            y += height;
                            continue;
                        }
                        if y >= 0 {
                            frame
                                .buffer_mut()
                                .set_line(area.x, area.y + y as u16, gutter, GUTTER);
                        }
                        let position = SignedPosition::from((GUTTER as i16, y as i16));
                        let size = Size::new(*cols, *rows);
                        if let Some(slice) = place_image(size, position, area) {
                            if let Some(placed) = shots.as_deref_mut() {
                                placed.image(slice, self.images.still_image(*key, now));
                            } else if let Some((protocol, next)) =
                                self.images.frame(*key, size, now)
                            {
                                SlicedImage::new(protocol, position)
                                    .render(area, frame.buffer_mut());
                                self.next_frame =
                                    [self.next_frame, next].into_iter().flatten().min();
                            }
                        }
                    }
                }
            }
            y += height;
        }
        for placement in &self.avatars {
            let ay = base_y + i32::from(placement.row);
            let position = SignedPosition::from((placement.col as i16, ay as i16));
            let size = Size::new(placement.cols, placement.rows);
            let Some(slice) = place_image(size, position, area) else {
                continue;
            };
            if let Some(placed) = shots.as_deref_mut() {
                placed.image(slice, self.images.avatar_image(&placement.key));
                continue;
            }
            if let Some(protocol) = self.images.frame_avatar(&placement.key, size) {
                SlicedImage::new(protocol, position).render(area, frame.buffer_mut());
            }
        }
        let Some(placed) = shots else {
            return;
        };
        for button in &self.buttons {
            let by = base_y + i32::from(button.row);
            let position = SignedPosition::from((button.col as i16, by as i16));
            if let Some(slice) = place_image(Size::new(button.cols, 1), position, area) {
                placed.buttons.push(ShotButton {
                    col: slice.col,
                    row: slice.row,
                    cols: slice.cols,
                    color: palette::rgb(button.color),
                    label: button.label.clone(),
                });
            }
        }
    }

    fn total_height(&self) -> u16 {
        self.blocks
            .iter()
            .map(Block::height)
            .fold(0u16, u16::saturating_add)
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let left = Line::from(vec![
            Span::styled("  # ", palette::muted()),
            Span::styled(CHANNEL, palette::bold(palette::NAME)),
        ]);
        let clock = format!(
            "{} {}",
            self.tz.dt(self.feed.clock).format("%a %b %-d %Y %H:%M"),
            self.tz.suffix(self.feed.clock)
        );
        let right = Line::from(vec![
            palette::span(clock, palette::muted()),
            palette::span("  ·  as ", palette::muted()),
            palette::span(self.viewer.clone(), palette::bold(palette::NAME)),
            Span::raw("  "),
        ]);
        let buffer = frame.buffer_mut();
        let width = right.width() as u16;
        if width + left.width() as u16 + 2 <= area.width {
            buffer.set_line(area.right() - width, area.y, &right, width);
        }
        buffer.set_line(area.x, area.y, &left, area.width);
    }

    fn draw_typing(&self, frame: &mut Frame, area: Rect) {
        let line = match &self.feed.pending {
            Some(Pending::Typing(name)) => Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("{:<4}", "•".repeat(self.tick % 3 + 1)),
                    palette::fg(palette::TEXT),
                ),
                Span::styled(name.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!(" {}", layout::TYPING)),
            ]),
            _ => match &self.status {
                Some(status) => Line::from(Span::styled(format!("  {status}"), palette::muted())),
                None => Line::default(),
            },
        };
        let hint = Line::from(palette::span(HINT, palette::muted()));
        let hint_width = hint.width() as u16;
        let buffer = frame.buffer_mut();
        if hint_width + MARGIN <= area.width {
            let x = area.right() - MARGIN - hint_width;
            let gap = u16::from(line.width() > 0);
            if line.width() as u16 + gap <= x {
                buffer.set_line(x, area.y, &hint, hint_width);
            }
        }
        buffer.set_line(area.x, area.y, &line, area.width);
    }

    fn draw_input(&self, frame: &mut Frame, area: Rect) {
        if area.height < 3 || area.width < 6 {
            return;
        }
        let mut inner = area;
        inner.x += MARGIN;
        inner.width = area.width.saturating_sub(MARGIN * 2);
        Fill::default()
            .style(Style::default().bg(palette::INPUT_BG))
            .render(inner, frame.buffer_mut());
        let text_y = inner.y + 1;
        let room = inner.width.saturating_sub(4) as usize;
        let shown = if self.input.is_empty() {
            palette::span(placeholder(), palette::muted())
        } else {
            palette::span(self.tail(room), palette::fg(palette::TEXT))
        };
        let buffer = frame.buffer_mut();
        buffer.set_span(inner.x + 2, text_y, &shown, room as u16);
        let cursor = shown.width() as u16;
        frame.set_cursor_position(Position::new(
            (inner.x + 2 + cursor).min(inner.right()),
            text_y,
        ));
    }

    fn tail(&self, room: usize) -> &str {
        let (mut width, mut start) = (0, self.input.len());
        for (i, ch) in self.input.char_indices().rev() {
            let w = ch.width().unwrap_or(0);
            if width + w > room {
                break;
            }
            (width, start) = (width + w, i);
        }
        &self.input[start..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::Bot;

    const CONTENT: u16 = 8;
    use crate::fixture::{
        app as new_app, app_with, app_with_bot, ctrl_key, screen, screen_at, term_key, type_line,
    };
    use ratatui::Terminal as TestTerminal;
    use ratatui::backend::TestBackend;
    use ratatui::style::Color;

    fn has(text: &str, words: &[&str]) {
        for word in words {
            assert!(text.contains(word), "missing {word}");
        }
    }

    #[test]
    fn renders_playback_and_controls() {
        let (t, mut app) = (Instant::now(), new_app(true));
        let text = screen(&mut app, t);
        has(&text, &["# gym-tracker", "Szn 3 has ended"]);
        let badge = format!(" {} ", layout::APP_LABEL);
        assert!(text.contains(&app.feed.bot.name) && text.contains(&badge));
        has(&text, &["@Jess", "🔥 2", "Adam used", "gym season end"]);
        for _ in 0..2 {
            app.handle(term_key(KeyCode::Tab));
        }
        has(
            &screen(&mut app, t),
            &[
                "as Jess",
                layout::EPHEMERAL_PREFIX.trim_end(),
                layout::DISMISS_LABEL,
            ],
        );
        for (w, h) in [(60, 4), (6, 20)] {
            let _ = screen_at(&mut new_app(true), w, h, t);
        }
        assert!(screen_at(&mut new_app(true), 60, 5, t).contains("gym-tracker"));
        let mut tail = new_app(true);
        tail.input = format!("aaaaa{}", "🔥".repeat(9));
        let tail_text = screen_at(&mut tail, 30, 20, t);
        assert!(tail_text.contains(&"🔥".repeat(9)) && !tail_text.contains("aaaaa"));
        type_line(&mut app, "/as marco");
        type_line(&mut app, "/gym season end");
        app.update(t);
        has(
            &screen(&mut app, t),
            &["Marco used", "gym season end", layout::THINKING],
        );
        let later = t + Duration::from_secs(5);
        app.update(later);
        assert!(screen(&mut app, later).contains("@Marco"));
        type_line(&mut app, "/ask");
        assert_eq!(
            (app.viewer.as_str(), app.status.as_deref()),
            ("Marco", None)
        );
        for ch in ['/', 'q'] {
            app.handle(term_key(KeyCode::Char(ch)));
        }
        assert_eq!((app.quit, app.input.as_str()), (false, "/q"));
        app.handle(term_key(KeyCode::Esc));
        app.handle(term_key(KeyCode::Char('q')));
        assert!(app.quit);
        let mut ctrl = new_app(true);
        ctrl.handle(ctrl_key('c'));
        assert!(ctrl.quit);
        let mut scrolled = new_app(true);
        scrolled.scroll = 7;
        type_line(&mut scrolled, "/gym season end");
        assert_eq!(scrolled.scroll, 0);
        let mut sixel = app_with(ProtocolType::Sixel, false);
        sixel.update(t);
        let _ = screen(&mut sixel, t);
        let _ = sixel.needs_clear();
        sixel.update(t + DOTS_EVERY * 2);
        assert!(!sixel.needs_clear());
        sixel.scroll_by(1);
        assert!(sixel.needs_clear() && !sixel.needs_clear());
    }

    #[test]
    fn custom_bot_identity_shows_in_header_and_thinking() {
        let fake = Color::Rgb(0x11, 0x22, 0x33);
        let bot = Bot {
            name: "Tester Bot".into(),
            color: fake,
            avatar: "TB".into(),
        };
        let (t, mut app) = (
            Instant::now(),
            app_with_bot(ProtocolType::Halfblocks, true, bot),
        );
        let text = screen(&mut app, t);
        let header = format!("Tester Bot  {}", layout::APP_LABEL);
        has(&text, &[&header]);
        assert!(!text.contains("Test Bot"));
        let mut terminal = TestTerminal::new(TestBackend::new(100, 40)).unwrap();
        terminal.draw(|frame| app.draw(frame, t)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut found = false;
        for y in 0..buffer.area.height {
            let mut row = String::new();
            let mut styles = Vec::new();
            for x in 0..buffer.area.width {
                let cell = &buffer[(x, y)];
                row.push_str(cell.symbol());
                styles.push(cell.style());
            }
            if let Some(pos) = row.find("Tester") {
                let col = row[..pos].chars().count();
                assert_eq!(styles[col].fg, Some(fake), "{row}");
                found = true;
            }
        }
        assert!(found);
        type_line(&mut app, "/gym season end");
        app.update(t);
        let thinking = screen(&mut app, t);
        assert!(thinking.contains("Tester Bot") && thinking.contains(layout::THINKING));
    }

    #[test]
    fn header_hint_and_left_edges_align() {
        for width in [100u16, 140] {
            let (height, t) = (30, Instant::now());
            let mut app = new_app(true);
            let text = screen_at(&mut app, width, height, t);
            let rows: Vec<&str> = text.lines().collect();
            let last_col = |line: &str| line.trim_end().chars().count() - 1;
            let header = rows[0];
            assert!(header.starts_with("  # gym-tracker"), "{header}");
            let hint_row = rows
                .iter()
                .position(|row| row.contains(HINT))
                .unwrap_or_else(|| panic!("missing hint at width {width}:\n{text}"));
            assert_eq!(hint_row, usize::from(height) - 4, "width {width}");
            let hint = rows[hint_row];
            assert!(hint.trim_start().starts_with(HINT), "{hint}");
            assert_eq!(last_col(header), last_col(hint), "width {width}");
            assert_eq!(last_col(header), usize::from(width) - 3, "width {width}");
            let mut terminal = TestTerminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| app.draw(frame, t)).unwrap();
            let buffer = terminal.backend().buffer();
            assert!(
                app.avatars
                    .iter()
                    .any(|a| a.col == 2 && a.cols == 4 && a.rows == 2),
                "width {width}"
            );
            let has_bg = |x: u16, color: Color| {
                (0..height).any(|y| buffer[(x, y)].style().bg == Some(color))
            };
            let composer_left = (0..width).find(|&x| has_bg(x, palette::INPUT_BG)).unwrap();
            let composer_right = (0..width)
                .rev()
                .find(|&x| has_bg(x, palette::INPUT_BG))
                .unwrap();
            assert_eq!(
                (composer_left, composer_right),
                (2, width - 3),
                "width {width}"
            );
        }
    }

    #[test]
    fn every_scenario_keeps_the_same_message_columns() {
        use crate::feed::{Body, Reply, starts_group};
        use gym_tracker_bot::sim::scenarios;

        let height = 500u16;
        for scenario in scenarios() {
            let mut app = {
                let mut picker = ratatui_image::picker::Picker::halfblocks();
                picker.set_protocol_type(ProtocolType::Halfblocks);
                App::new(
                    Box::new((scenario.build)()),
                    Images::new(picker),
                    1.0,
                    true,
                    Bot::default(),
                )
            };
            app.debug_ids = true;
            for width in [100u16, 140, 162] {
                let mut terminal = TestTerminal::new(TestBackend::new(width, height)).unwrap();
                terminal
                    .draw(|frame| app.draw(frame, Instant::now()))
                    .unwrap();
                let buffer = terminal.backend().buffer();
                let sym = |x: u16, y: u16| buffer[(x, y)].symbol();
                let is_space = |x: u16, y: u16| sym(x, y).trim().is_empty();
                let total: u16 = app.blocks.iter().map(Block::height).sum();
                let body_height = height - 6;
                assert!(
                    total <= body_height,
                    "{} {width}: feed needs {total} rows, body is {body_height}",
                    scenario.name
                );
                let mut image_rows = vec![false; usize::from(height)];
                let mut cursor = 2 + (body_height - total);
                for block in &app.blocks {
                    let rows = block.height();
                    if matches!(block, Block::Image { .. }) {
                        for y in cursor..cursor + rows {
                            image_rows[usize::from(y)] = true;
                        }
                    }
                    cursor += rows;
                }
                let cell_char = |x: u16, y: u16| {
                    let s = sym(x, y);
                    let mut chars = s.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) => Some(c),
                        _ => None,
                    }
                };
                let row_text =
                    |y: u16| -> String { (0..width).map(|x| sym(x, y)).collect::<String>() };
                let feed = 2..height - 4;
                for y in feed.clone() {
                    let non: Vec<u16> = (0..width).filter(|&x| !is_space(x, y)).collect();
                    if non.is_empty() || sym(2, y) == "─" {
                        continue;
                    }
                    for bad in [0u16, 1, 6, 7] {
                        assert!(
                            is_space(bad, y),
                            "{} {width}: y={y} glyph at col {bad}: {:?}",
                            scenario.name,
                            row_text(y)
                        );
                    }
                    if image_rows[usize::from(y)] {
                        let cell = &buffer[(CONTENT, y)];
                        let style = cell.style();
                        assert!(
                            !cell.symbol().trim().is_empty()
                                || style.fg != Some(palette::TEXT)
                                || style.bg != Some(palette::BG),
                            "{} {width}: y={y} image missing at col {}: {:?}",
                            scenario.name,
                            CONTENT,
                            row_text(y)
                        );
                    } else if let Some(&first) = non.iter().find(|&&x| x >= 6) {
                        assert_eq!(
                            first,
                            CONTENT,
                            "{} {width}: y={y} content starts at col {first}: {:?}",
                            scenario.name,
                            row_text(y)
                        );
                    }
                }

                let mut expected = Vec::new();
                let mut previous: Option<&crate::feed::Entry> = None;
                for entry in app
                    .feed
                    .entries
                    .iter()
                    .filter(|entry| entry.visible_to(&app.viewer))
                {
                    let new_day =
                        previous.is_none_or(|p| p.at.date_naive() != entry.at.date_naive());
                    if let Body::Reply {
                        reply: Reply::Post { id, .. },
                        ..
                    } = &entry.body
                    {
                        expected.push((*id, new_day || starts_group(previous, entry)));
                    }
                    previous = Some(entry);
                }
                let bot_name = app.feed.bot.name.clone();
                let mut headers = 0;
                for (id, first) in &expected {
                    let mut found = Vec::new();
                    for y in feed.clone() {
                        for x in 0..width {
                            if sym(x, y) != "#" {
                                continue;
                            }
                            let mut digits = String::new();
                            let mut cx = x + 1;
                            while cx < width && cell_char(cx, y).is_some_and(|c| c.is_ascii_digit())
                            {
                                digits.push_str(sym(cx, y));
                                cx += 1;
                            }
                            if digits == id.to_string()
                                && (cx >= width
                                    || !cell_char(cx, y).is_some_and(|c| c.is_ascii_digit()))
                            {
                                found.push((y, x));
                            }
                        }
                    }
                    assert_eq!(
                        found.len(),
                        1,
                        "{} {width}: post #{id} should appear once: {found:?}",
                        scenario.name
                    );
                    let (y, x) = found[0];
                    if *first {
                        assert!(
                            x > CONTENT,
                            "{} {width}: first post #{id} id belongs in the header: {x}",
                            scenario.name
                        );
                        for (i, ch) in bot_name.chars().enumerate() {
                            assert_eq!(
                                sym(CONTENT + i as u16, y),
                                ch.to_string(),
                                "{} {width}: bot name at col {}: {:?}",
                                scenario.name,
                                CONTENT + i as u16,
                                row_text(y)
                            );
                        }
                        headers += 1;
                    } else {
                        assert!(
                            x <= 5,
                            "{} {width}: continuation #{id} id belongs in the gutter: {x}",
                            scenario.name
                        );
                    }
                }
                assert_eq!(
                    headers,
                    expected.iter().filter(|(_, first)| *first).count(),
                    "{} {width}",
                    scenario.name
                );
                let top_row = 2 + (body_height - total);
                let msg_avatars: Vec<_> = app
                    .avatars
                    .iter()
                    .filter(|a| a.col == 2 && a.cols == 4 && a.rows == 2)
                    .collect();
                assert_eq!(
                    msg_avatars.len(),
                    headers,
                    "{} {width}: one message avatar per header",
                    scenario.name
                );
                for avatar in &msg_avatars {
                    let y = top_row + avatar.row;
                    for dy in 0..2 {
                        for x in 2..=5 {
                            assert!(
                                !is_space(x, y + dy),
                                "{} {width}: avatar cell blank at ({x}, {}): {:?}",
                                scenario.name,
                                y + dy,
                                row_text(y + dy)
                            );
                        }
                    }
                    for (i, ch) in bot_name.chars().enumerate() {
                        assert_eq!(
                            sym(CONTENT + i as u16, y),
                            ch.to_string(),
                            "{} {width}: avatar header name at col {}",
                            scenario.name,
                            CONTENT + i as u16
                        );
                    }
                }
                let commands = app
                    .feed
                    .entries
                    .iter()
                    .filter(|entry| entry.visible_to(&app.viewer))
                    .filter(|entry| {
                        matches!(
                            entry.body,
                            Body::Command(_)
                                | Body::Reply {
                                    invoked: Some(_),
                                    ..
                                }
                        )
                    })
                    .count();
                let mini: Vec<_> = app
                    .avatars
                    .iter()
                    .filter(|a| a.col == CONTENT && a.cols == 2 && a.rows == 1)
                    .collect();
                assert_eq!(
                    mini.len(),
                    commands,
                    "{} {width}: mini avatars",
                    scenario.name
                );
                for avatar in &mini {
                    let y = top_row + avatar.row;
                    for x in CONTENT..CONTENT + 2 {
                        assert!(
                            !is_space(x, y),
                            "{} {width}: mini avatar blank at col {x}: {:?}",
                            scenario.name,
                            row_text(y)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cursor_sits_after_placeholder_and_debug_ids_are_opt_in() {
        let t = Instant::now();
        let mut app = new_app(true);
        let mut terminal = TestTerminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| app.draw(frame, t)).unwrap();
        let pos = terminal.backend().cursor_position();
        let buffer = terminal.backend().buffer();
        let row: String = (0..80)
            .map(|x| buffer[(x, pos.y)].symbol())
            .collect::<String>();
        let placeholder = placeholder();
        let start = row.find(&placeholder).unwrap();
        assert!(
            pos.x as usize >= start + placeholder.len(),
            "cursor {pos:?} covers placeholder at col {start}: {row:?}"
        );
        let text = screen_at(&mut app, 80, 24, t);
        assert!(
            !text.contains("#1") && !text.contains("#2"),
            "post ids hidden by default: {text}"
        );
        let mut debug = new_app(true).with_debug_ids(true);
        assert!(screen(&mut debug, t).contains("#1"));
        let mut zoned = new_app(true).with_tz(Zone::parse("-05:00").unwrap());
        let header = screen_at(&mut zoned, 100, 24, t);
        assert!(header.lines().next().unwrap().contains("07:05"), "{header}");
        assert!(
            header.lines().next().unwrap().contains("UTC-05:00"),
            "{header}"
        );
    }

    fn avatar_cells(
        initials: &str,
        color: [u8; 3],
        cols: u16,
        rows: u16,
    ) -> Vec<(String, Option<Color>, Option<Color>)> {
        use ratatui_image::picker::Picker;

        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Halfblocks);
        let key = layout::AvatarKey {
            initials: initials.into(),
            color,
        };
        let mut images = Images::new(picker);
        images.load_avatar(&key);
        let protocol = images.frame_avatar(&key, Size::new(cols, rows)).unwrap();
        let mut terminal = TestTerminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal
            .draw(|frame| {
                Fill::default()
                    .style(palette::fg(palette::TEXT).bg(palette::BG))
                    .render(frame.area(), frame.buffer_mut());
                SlicedImage::new(protocol, SignedPosition::from((0i16, 0i16)))
                    .render(frame.area(), frame.buffer_mut());
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..rows)
            .flat_map(|y| {
                (0..cols).map(move |x| {
                    let cell = &buffer[(x, y)];
                    (cell.symbol().to_string(), cell.style().fg, cell.style().bg)
                })
            })
            .collect()
    }

    #[test]
    fn avatars_are_round_images_with_expected_initials_and_fallback_circles() {
        let t = Instant::now();
        let mut app = new_app(true);
        let (width, height) = (100u16, 30u16);
        let mut terminal = TestTerminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame, t)).unwrap();
        let buffer = terminal.backend().buffer();
        let total = app.total_height();
        let top_row = 2 + ((height - 6) - total);
        let cells = |buffer: &ratatui::buffer::Buffer, col: u16, y: u16, cols: u16, rows: u16| {
            (0..rows)
                .flat_map(|dy| {
                    (0..cols).map(move |dx| {
                        let cell = &buffer[(col + dx, y + dy)];
                        (cell.symbol().to_string(), cell.style().fg, cell.style().bg)
                    })
                })
                .collect::<Vec<_>>()
        };
        let msg = app
            .avatars
            .iter()
            .find(|a| a.col == 2 && a.cols == 4 && a.rows == 2)
            .unwrap()
            .clone();
        let color = palette::rgb(palette::avatar(&app.feed.bot.name));
        let expected = avatar_cells("TB", color, 4, 2);
        assert_eq!(cells(buffer, msg.col, top_row + msg.row, 4, 2), expected);
        assert_ne!(expected, avatar_cells("T", color, 4, 2));
        assert_ne!(expected, avatar_cells("TX", color, 4, 2));
        let mini = app
            .avatars
            .iter()
            .find(|a| a.col == 8 && a.cols == 2 && a.rows == 1)
            .unwrap()
            .clone();
        let user_color = palette::rgb(palette::avatar("Adam"));
        assert_eq!(
            cells(buffer, mini.col, top_row + mini.row, 2, 1),
            avatar_cells("A", user_color, 2, 1)
        );

        app.images.clear_avatars();
        let mut terminal = TestTerminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame, t)).unwrap();
        let buffer = terminal.backend().buffer();
        let glyphs = |x: u16, y: u16, n: u16| {
            (x..x + n)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        };
        let y = top_row + msg.row;
        assert_eq!(glyphs(2, y, 4), "▄TB▄");
        assert_eq!(glyphs(2, y + 1, 4), "▀██▀");
        let my = top_row + mini.row;
        assert_eq!(glyphs(mini.col, my, 2), "◖◗");
    }

    #[test]
    fn ctrl_s_saves_screen_without_touching_input() {
        let (t, mut app) = (Instant::now(), new_app(true));
        let dir = std::env::temp_dir().join(format!("sim-ctrl-s-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.shot_dir = dir.clone();
        app.name = "test".into();
        let _ = screen_at(&mut app, 60, 20, t);
        app.input = "hello".into();
        // Through the tty decoder: raw mode delivers Ctrl-S as byte 0x13.
        let ctrl_s = crate::fixture::decode_parts(&[b"\x13"]);
        assert_eq!(ctrl_s, [ctrl_key('s')]);
        for event in ctrl_s {
            app.handle(event);
        }
        app.update(t);
        assert_eq!(app.input, "hello");
        let first = std::fs::read(dir.join("test-1.png")).unwrap();
        assert!(first.starts_with(&[0x89, b'P', b'N', b'G']));
        assert!(
            app.status
                .as_deref()
                .is_some_and(|status| status.starts_with(SAVED_PREFIX))
        );
        app.handle(ctrl_key('s'));
        app.update(t + Duration::from_millis(10));
        assert!(dir.join("test-2.png").exists());
        app.update(t + Duration::from_secs(10));
        assert!(app.status.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ephemeral_replies_and_system_notices_render_cleanly() {
        use gym_tracker_bot::sim::Sim;

        let t = Instant::now();
        let mut picker = ratatui_image::picker::Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Halfblocks);
        let mut app = App::new(
            Box::new(Sim::demo()),
            Images::new(picker),
            1.0,
            true,
            Bot::default(),
        );
        type_line(&mut app, "/gym log yoga");
        app.update(t);
        let later = t + Duration::from_millis(600);
        app.update(later);
        let text = screen_at(&mut app, 120, 20, later);
        let badge = format!(" {} ", layout::APP_LABEL);
        assert!(
            text.contains(&app.feed.bot.name) && text.contains(&badge),
            "{text}"
        );
        let footer = text
            .lines()
            .find(|line| line.contains(layout::EPHEMERAL_PREFIX))
            .unwrap_or_else(|| panic!("missing ephemeral footer: {text}"));
        assert!(footer.contains(layout::DISMISS_LABEL), "{footer}");
        assert_eq!(
            footer.len() - footer.trim_start().len(),
            usize::from(CONTENT),
            "{footer}"
        );
        let header = text.lines().find(|line| line.contains(&badge)).unwrap();
        assert!(!header.contains('#'), "{header}");

        let feed = crate::fixture::feed_with(&[crate::fixture::no_response("Adam")]);
        let joined = crate::fixture::layout_texts(&feed, "Adam", 120, None).join("\n");
        assert!(joined.contains(layout::NO_RESPONSE), "{joined}");
        assert!(!joined.contains(layout::EPHEMERAL_PREFIX), "{joined}");
        assert!(!joined.contains(layout::APP_LABEL), "{joined}");
        let spoken =
            crate::fixture::feed_with(&[crate::fixture::ephemeral("Adam", layout::NO_RESPONSE)]);
        let spoken = crate::fixture::layout_texts(&spoken, "Adam", 120, None).join("\n");
        assert!(
            spoken.contains(layout::NO_RESPONSE)
                && spoken.contains(layout::EPHEMERAL_PREFIX)
                && spoken.contains(layout::APP_LABEL),
            "{spoken}"
        );
        let notice = joined
            .lines()
            .find(|line| line.contains(layout::NO_RESPONSE))
            .unwrap();
        assert_eq!(
            notice.len() - notice.trim_start().len(),
            usize::from(CONTENT),
            "{notice}"
        );
        assert!(
            !crate::fixture::layout_texts(&feed, "Marco", 120, None)
                .join("\n")
                .contains(layout::NO_RESPONSE),
            "only the target viewer sees the notice"
        );
    }

    #[test]
    fn gif_frames_are_capped_and_run_from_top_to_bottom() {
        use gym_tracker_bot::sim::Author;

        let at = crate::fixture::now();
        let mut events = vec![Event::Clock(at)];
        for i in 0..24u8 {
            events.push(Event::Post {
                id: usize::from(i) + 1,
                author: Author::Bot,
                post: crate::fixture::post(&format!("marker {i:02}"), Vec::new()),
            });
        }
        struct ScrollDriver {
            events: Vec<Event>,
            at: chrono::DateTime<chrono::Utc>,
        }
        impl Driver for ScrollDriver {
            fn users(&self) -> Vec<String> {
                vec!["Adam".into()]
            }
            fn now(&self) -> chrono::DateTime<chrono::Utc> {
                self.at
            }
            fn history(&self) -> &[Event] {
                &self.events
            }
            fn mention(&self, _: u64) -> Option<String> {
                None
            }
            fn run_line(&mut self, _: &str, _: &str) -> Vec<Event> {
                Vec::new()
            }
        }
        let mut picker = ratatui_image::picker::Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Halfblocks);
        let mut app = App::new(
            Box::new(ScrollDriver { events, at }),
            Images::new(picker),
            1.0,
            true,
            Bot::default(),
        );
        let (w, h, t) = (80u16, 15u16, Instant::now());
        let text = |capture: &Capture| -> String {
            (0..capture.rows)
                .map(|y| {
                    (0..capture.cols)
                        .map(|x| {
                            capture.cells
                                [usize::from(y) * usize::from(capture.cols) + usize::from(x)]
                            .symbol
                            .as_str()
                        })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let frames = app.capture_gif_frames(w, h, t, 4);
        assert!(
            (2..=4).contains(&frames.len()),
            "expected 2..=4 frames, got {}",
            frames.len()
        );
        let top = text(&frames[0]);
        let bottom = text(frames.last().unwrap());
        assert!(
            top.contains("marker 00") && !top.contains("marker 23"),
            "first frame is the top of the feed:\n{top}"
        );
        assert!(
            bottom.contains("marker 23") && !bottom.contains("marker 00"),
            "last frame is the bottom of the feed:\n{bottom}"
        );
        for pair in frames.windows(2) {
            assert!(
                text(&pair[0]) != text(&pair[1]),
                "distinct scroll positions"
            );
        }
        let one = app.capture_gif_frames(w, h, t, 1);
        assert_eq!(one.len(), 1);
        assert!(text(&one[0]).contains("marker 23"));
        assert_eq!(
            text(&one[0]),
            text(&app.capture(w, h, t)),
            "max_frames 1 is scroll 0"
        );
    }
}

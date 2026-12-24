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

use crate::feed::{Feed, Pending, steps};
use crate::images::Images;
use crate::layout::{self, Block, Ctx, GUTTER};
use crate::palette;
use crate::player::Player;

const CHANNEL: &str = "gym-tracker";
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
    layout_width: u16,
    dirty: Dirty,
    tick: usize,
    next_dots: Instant,
    next_frame: Option<Instant>,
    view_height: u16,
    last_top: Option<u16>,
    pub quit: bool,
}

impl App {
    pub fn new(driver: Box<dyn Driver>, images: Images, speed: f64, all: bool) -> Self {
        let history = driver.history();
        let start = history
            .iter()
            .find_map(|event| match event {
                Event::Clock(at) => Some(*at),
                _ => None,
            })
            .unwrap_or_else(|| driver.now());
        let mut feed = Feed::new(start);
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
            quit: false,
        }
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
        if let Some(next) = users
            .iter()
            .position(|u| *u == self.viewer)
            .map(|i| (i + 1) % users.len())
        {
            self.set_viewer(users[next].clone());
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
        let switch = if line == "/as" {
            Some("")
        } else {
            line.strip_prefix("/as ")
        };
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
        let area = frame.area();
        Fill::default()
            .style(palette::fg(palette::TEXT).bg(palette::BG))
            .render(area, frame.buffer_mut());
        let [header, rule, body, typing, input] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .areas(area);
        self.draw_header(frame, header);
        frame.buffer_mut().set_string(
            rule.x,
            rule.y,
            "▔".repeat(rule.width as usize),
            palette::fg(palette::HEADER_BORDER),
        );
        self.draw_feed(frame, body, now);
        self.draw_typing(frame, typing);
        self.draw_input(frame, input);
    }

    fn relayout(&mut self, width: u16) {
        if !self.dirty.layout && width == self.layout_width {
            return;
        }
        self.dirty.layout = false;
        self.images.load(&self.feed);
        self.blocks = layout::layout(
            &self.feed,
            &Ctx {
                viewer: &self.viewer,
                width,
                resolve: &|id| self.driver.mention(id),
                image_size: &|key| self.images.size(key),
                font: self.images.font(),
                tick: self.tick,
            },
        );
        self.layout_width = width;
    }

    fn draw_feed(&mut self, frame: &mut Frame, area: Rect, now: Instant) {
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
                        if let Some((protocol, next)) =
                            self.images.frame(*key, Size::new(*cols, *rows), now)
                        {
                            SlicedImage::new(
                                protocol,
                                SignedPosition::from((GUTTER as i16, y as i16)),
                            )
                            .render(area, frame.buffer_mut());
                            self.next_frame = match (self.next_frame, next) {
                                (Some(a), Some(b)) => Some(a.min(b)),
                                (a, b) => a.or(b),
                            };
                        }
                    }
                }
            }
            y += height;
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
        let right = Line::from(vec![
            Span::styled(
                self.feed.clock.format("%a %b %-d %Y %H:%M UTC").to_string(),
                palette::muted(),
            ),
            Span::styled("  ·  as ", palette::muted()),
            Span::styled(self.viewer.clone(), palette::bold(palette::NAME)),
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
                Span::raw(" is typing…"),
            ]),
            _ => match &self.status {
                Some(status) => Line::from(Span::styled(format!("  {status}"), palette::muted())),
                None => Line::default(),
            },
        };
        frame
            .buffer_mut()
            .set_line(area.x, area.y, &line, area.width);
    }

    fn draw_input(&self, frame: &mut Frame, area: Rect) {
        if area.height < 3 || area.width < 6 {
            return;
        }
        let inner = Rect {
            x: area.x + 2,
            width: area.width.saturating_sub(4),
            ..area
        };
        Fill::default()
            .style(Style::default().bg(palette::INPUT_BG))
            .render(inner, frame.buffer_mut());
        let text_y = inner.y + 1;
        let room = inner.width.saturating_sub(4) as usize;
        let shown = if self.input.is_empty() {
            Span::styled(format!("Message #{CHANNEL}"), palette::muted())
        } else {
            Span::styled(self.tail(room), palette::fg(palette::TEXT))
        };
        let hint = Line::from(Span::styled(
            "Tab switch user · PgUp/PgDn scroll · q quit ",
            palette::muted(),
        ));
        let buffer = frame.buffer_mut();
        buffer.set_span(inner.x + 2, text_y, &shown, room as u16);
        let hint_width = hint.width() as u16;
        if inner.height >= 2 && hint_width + 2 < inner.width {
            buffer.set_line(
                inner.right() - hint_width,
                inner.bottom() - 1,
                &hint,
                hint_width,
            );
        }
        let cursor = if self.input.is_empty() {
            0
        } else {
            shown.width() as u16
        };
        frame.set_cursor_position(Position::new(inner.x + 2 + cursor, text_y));
    }

    fn tail(&self, room: usize) -> &str {
        let mut width = 0;
        let mut start = self.input.len();
        for (i, ch) in self.input.char_indices().rev() {
            let w = ch.width().unwrap_or(0);
            if width + w > room {
                break;
            }
            width += w;
            start = i;
        }
        &self.input[start..]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    #[test]
    fn renders_channel_ephemeral_and_tiny_terminals() {
        let mut app = fixture::app(true);
        let text = fixture::screen(&mut app, Instant::now());
        for wanted in [
            "# gym-tracker",
            "Adam used /gym season end include_current_week: False",
            "Strive Together  APP",
            "Szn 3 has ended",
            "@Jess",
            "🔥 2",
            "Message #gym-tracker",
        ] {
            assert!(text.contains(wanted), "missing {wanted}");
        }
        assert!(!text.contains("Only you can see this"));
        for _ in 0..2 {
            app.handle(fixture::term_key(KeyCode::Tab));
        }
        let text = fixture::screen(&mut app, Instant::now());
        assert!(text.contains("as Jess") && text.contains("Your goal is 4"));
        assert!(
            text.contains("Only you can see this • Dismiss message"),
            "{text}"
        );
        for (width, height) in [(60, 4), (60, 5), (6, 20), (4, 4)] {
            let mut small = fixture::app(true);
            let screen = fixture::screen_at(&mut small, width, height, Instant::now());
            assert_eq!(screen.lines().count(), height as usize);
            if width >= 60 {
                assert!(screen.contains("gym-tracker"), "{width}x{height}: {screen}");
            }
        }
    }

    #[test]
    fn playback_input_keys_and_dirty_flags() {
        let mut app = fixture::app(true);
        fixture::type_line(&mut app, "/as marco");
        fixture::type_line(&mut app, "/gym season end");
        let t0 = Instant::now();
        app.update(t0);
        let thinking = fixture::screen(&mut app, t0);
        assert!(thinking.contains("Marco used /gym season end"));
        assert!(thinking.contains("Strive Together is thinking…"));
        let later = t0 + Duration::from_secs(5);
        app.update(later);
        assert!(fixture::screen(&mut app, later).contains("Pong for @Marco"));
        let mut hist = fixture::app(false);
        hist.update(t0);
        assert!(fixture::screen(&mut hist, t0).contains("Strive Together is thinking…"));
        hist.update(t0 + Duration::from_millis(3200));
        assert!(
            fixture::screen(&mut hist, t0 + Duration::from_millis(3200))
                .contains("Strive Together is typing…")
        );

        let mut app = fixture::app(true);
        fixture::type_line(&mut app, "/ask");
        assert_eq!((app.viewer.as_str(), app.status.as_deref()), ("Adam", None));
        fixture::type_line(&mut app, "/as jess");
        assert_eq!(app.viewer, "Jess");
        app.handle(fixture::term_key(KeyCode::Char('/')));
        app.handle(fixture::term_key(KeyCode::Char('q')));
        assert_eq!((app.quit, app.input.as_str()), (false, "/q"));
        app.handle(fixture::term_key(KeyCode::Esc));
        app.handle(fixture::term_key(KeyCode::Char('q')));
        assert!(app.quit);

        let mut ctrl = fixture::app(true);
        ctrl.handle(TermEvent::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )));
        assert!(ctrl.quit);

        let mut scrolled = fixture::app(true);
        scrolled.scroll = 7;
        fixture::type_line(&mut scrolled, "/gym season end");
        assert_eq!(scrolled.scroll, 0);

        let mut app = fixture::app_with(ProtocolType::Sixel, false);
        app.update(t0);
        let _ = fixture::screen(&mut app, t0);
        let _ = app.needs_clear();
        app.update(t0 + DOTS_EVERY * 2);
        assert!(!app.needs_clear());
        app.scroll_by(1);
        assert!(app.needs_clear());
        assert!(!app.needs_clear());

        let mut app = fixture::app(true);
        app.input = format!("aaaaa{}", "🔥".repeat(9));
        let screen = fixture::screen_at(&mut app, 30, 20, t0);
        assert!(
            screen.contains(&"🔥".repeat(9)) && !screen.contains("aaaaa"),
            "{screen}"
        );
    }
}

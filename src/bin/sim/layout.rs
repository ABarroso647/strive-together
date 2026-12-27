use chrono::{DateTime, Days, NaiveDate, Utc};
use gym_tracker_bot::core::respond::{Button, ButtonStyle};
use gym_tracker_bot::core::{File, FileKind};
use gym_tracker_bot::sim::Author;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::feed::{
    Audience, Body, Bot, Entry, Feed, Invocation, Pending, Reactions, Reply, starts_group,
};
use crate::markdown::{self, Resolve};
use crate::media;
use crate::palette;
use crate::tz::Zone;

pub const GUTTER: u16 = 8;
pub const DESKTOP_CONTENT: u16 = 95;
pub const MOBILE_CONTENT: u16 = 38;
pub const NO_RESPONSE: &str = "The application did not respond";
pub const EPHEMERAL_PREFIX: &str = "Only you can see this • ";
pub const DISMISS_LABEL: &str = "Dismiss message";
pub const THINKING: &str = "is thinking…";
pub const TYPING: &str = "is typing…";
pub const TODAY_AT: &str = "Today at ";
pub const YESTERDAY_AT: &str = "Yesterday at ";
pub const APP_LABEL: &str = "APP";
pub const USED_SEPARATOR: &str = " used ";
pub const ADD_REACTION_EMOJI: &str = "🙂";
/// Discord's four-square app-command icon; `∷` is in DejaVu Sans Mono and in terminal fonts.
pub const COMMAND_ICON: &str = "∷";
const BUTTON_PAD: &str = "  ";
pub type MediaKey = (usize, usize);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AvatarKey {
    pub initials: String,
    pub color: [u8; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct AvatarPlacement {
    pub key: AvatarKey,
    pub row: u16,
    pub col: u16,
    pub cols: u16,
    pub rows: u16,
}

/// A prompt button's cell run, reported so the image taker draws chips from layout data.
#[derive(Debug, Clone, PartialEq)]
pub struct ButtonPlacement {
    pub row: u16,
    pub col: u16,
    pub cols: u16,
    pub color: Color,
    pub label: String,
}

pub struct Layout {
    pub blocks: Vec<Block>,
    pub avatars: Vec<AvatarPlacement>,
    pub buttons: Vec<ButtonPlacement>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(Line<'static>),
    Image {
        key: MediaKey,
        gutter: Line<'static>,
        cols: u16,
        rows: u16,
    },
}

impl Block {
    pub fn height(&self) -> u16 {
        match self {
            Block::Text(_) => 1,
            Block::Image { rows, .. } => *rows,
        }
    }
}

pub struct Ctx<'a> {
    pub viewer: &'a str,
    pub width: u16,
    pub resolve: Resolve<'a>,
    pub image_size: &'a dyn Fn(MediaKey) -> Option<(u32, u32)>,
    pub font: (u16, u16),
    pub tick: usize,
    pub tz: Zone,
    pub max_content: u16,
    pub debug_ids: bool,
}

#[derive(Clone, Copy)]
enum Actor<'a> {
    Bot,
    User(&'a str),
}

impl Actor<'_> {
    fn bot(self) -> bool {
        matches!(self, Actor::Bot)
    }
}

enum Kind<'a> {
    Post {
        id: usize,
        reactions: &'a [Reactions],
    },
    Prompt {
        buttons: &'a [Button],
    },
    Ephemeral,
    Notice,
    Thinking(Audience),
}

impl Kind<'_> {
    fn id(&self) -> Option<usize> {
        match self {
            Kind::Post { id, .. } => Some(*id),
            _ => None,
        }
    }

    fn reactions(&self) -> &[Reactions] {
        match self {
            Kind::Post { reactions, .. } => reactions,
            _ => &[],
        }
    }

    fn buttons(&self) -> &[Button] {
        match self {
            Kind::Prompt { buttons } => buttons,
            _ => &[],
        }
    }

    fn ephemeral(&self) -> bool {
        match self {
            Kind::Post { .. } | Kind::Notice => false,
            Kind::Prompt { .. } | Kind::Ephemeral => true,
            Kind::Thinking(audience) => !matches!(audience, Audience::Everyone),
        }
    }
}

struct Message<'a> {
    first: bool,
    invoked: Option<&'a Invocation>,
    actor: Actor<'a>,
    at: Option<DateTime<Utc>>,
    content: Vec<markdown::TextLine>,
    files: Vec<(MediaKey, &'a File)>,
    kind: Kind<'a>,
    highlight: bool,
}

fn mentions_viewer(content: &str, ctx: &Ctx) -> bool {
    let mut rest = content;
    while let Some(pos) = rest.find("<@") {
        rest = &rest[pos + 2..];
        let rest_trimmed = rest.strip_prefix('!').unwrap_or(rest);
        let end = rest_trimmed.find('>').unwrap_or(0);
        if let Ok(id) = rest_trimmed[..end].parse::<u64>()
            && (ctx.resolve)(id).as_deref() == Some(ctx.viewer)
        {
            return true;
        }
    }
    false
}

pub fn layout(feed: &Feed, ctx: &Ctx) -> Layout {
    let mut out = Out {
        blocks: Vec::new(),
        avatars: Vec::new(),
        buttons: Vec::new(),
        rows: 0,
        ctx,
        now: feed.clock,
        bot: &feed.bot,
    };
    let mut previous: Option<&Entry> = None;
    for entry in feed.entries.iter().filter(|e| e.visible_to(ctx.viewer)) {
        let day = ctx.tz.dt(entry.at).date_naive();
        let new_day = previous.is_none_or(|p| ctx.tz.dt(p.at).date_naive() != day);
        if new_day {
            out.blank();
            out.divider(day);
        }
        match &entry.body {
            Body::Command(invocation) => {
                out.blank();
                let row = out.rows;
                out.text(Line::from(invocation_spans(invocation)));
                out.avatar(AvatarPlacement {
                    key: user_mini_key(&invocation.user),
                    row,
                    col: GUTTER,
                    cols: 2,
                    rows: 1,
                });
            }
            Body::Reply { invoked, reply } => {
                let at = Some(entry.at);
                let invoked = invoked.as_ref();
                match reply {
                    Reply::Post { id, author, post } => out.message(Message {
                        first: new_day || starts_group(previous, entry),
                        invoked,
                        actor: match author {
                            Author::Bot => Actor::Bot,
                            Author::User(name) => Actor::User(name),
                        },
                        at,
                        content: markdown::render(
                            &post.content,
                            palette::fg(palette::TEXT),
                            ctx.resolve,
                            feed.clock,
                            ctx.tz,
                        ),
                        files: post
                            .files
                            .iter()
                            .enumerate()
                            .map(|(i, file)| ((*id, i), file))
                            .collect(),
                        kind: Kind::Post {
                            id: *id,
                            reactions: feed.reactions_on(*id),
                        },
                        highlight: mentions_viewer(&post.content, ctx),
                    }),
                    Reply::Prompt { text, buttons, .. } => out.message(Message {
                        first: true,
                        invoked,
                        actor: Actor::Bot,
                        at,
                        content: markdown::render(
                            text,
                            palette::fg(palette::TEXT),
                            ctx.resolve,
                            feed.clock,
                            ctx.tz,
                        ),
                        files: Vec::new(),
                        kind: Kind::Prompt { buttons },
                        highlight: false,
                    }),
                    Reply::Ephemeral { text, .. } => out.message(Message {
                        first: true,
                        invoked,
                        actor: Actor::Bot,
                        at,
                        content: markdown::render(
                            text,
                            palette::fg(palette::TEXT),
                            ctx.resolve,
                            feed.clock,
                            ctx.tz,
                        ),
                        files: Vec::new(),
                        kind: Kind::Ephemeral,
                        highlight: false,
                    }),
                    Reply::NoResponse { .. } => out.message(Message {
                        first: true,
                        invoked,
                        actor: Actor::Bot,
                        at,
                        content: vec![
                            Line::from(palette::span(NO_RESPONSE, palette::muted())).into(),
                        ],
                        files: Vec::new(),
                        kind: Kind::Notice,
                        highlight: false,
                    }),
                }
            }
        }
        previous = Some(entry);
    }
    if let Some(Pending::Thinking { invoked, audience }) = &feed.pending
        && audience.visible_to(ctx.viewer)
    {
        let dots = "•".repeat(ctx.tick % 3 + 1);
        out.message(Message {
            first: true,
            invoked: Some(invoked),
            actor: Actor::Bot,
            at: None,
            content: vec![
                Line::from(palette::span(
                    format!("{dots:<3} {} {THINKING}", feed.bot.name),
                    palette::fg(palette::MUTED).add_modifier(Modifier::ITALIC),
                ))
                .into(),
            ],
            files: Vec::new(),
            kind: Kind::Thinking(audience.clone()),
            highlight: false,
        });
    }
    Layout {
        blocks: out.blocks,
        avatars: out.avatars,
        buttons: out.buttons,
    }
}

struct Out<'a> {
    blocks: Vec<Block>,
    avatars: Vec<AvatarPlacement>,
    buttons: Vec<ButtonPlacement>,
    rows: u16,
    ctx: &'a Ctx<'a>,
    now: DateTime<Utc>,
    bot: &'a Bot,
}

impl Out<'_> {
    fn text(&mut self, line: Line<'static>) {
        self.blocks.push(Block::Text(line));
        self.rows += 1;
    }

    fn avatar(&mut self, placement: AvatarPlacement) {
        self.avatars.push(placement);
    }

    fn blank(&mut self) {
        if !self.blocks.is_empty() && self.blocks.last() != Some(&Block::Text(Line::default())) {
            self.text(Line::default());
        }
    }

    fn divider(&mut self, date: NaiveDate) {
        let label = format!(" {} ", date.format("%B %-d, %Y"));
        let width = self.ctx.width.saturating_sub(4) as usize;
        let side = width.saturating_sub(label.chars().count()) / 2;
        let line = palette::fg(palette::DIVIDER);
        let count = label.chars().count();
        self.text(Line::from(vec![
            Span::raw("  "),
            Span::styled("─".repeat(side), line),
            Span::styled(label, palette::bold(palette::MUTED)),
            Span::styled("─".repeat(width.saturating_sub(side + count)), line),
        ]));
    }

    fn message(&mut self, message: Message) {
        let notice = matches!(message.kind, Kind::Notice);
        let highlight = message.highlight && !notice;
        self.blank();
        if let Some(invoked) = message.invoked {
            let row = self.rows;
            self.text(Line::from(invocation_spans(invoked)));
            self.avatar(AvatarPlacement {
                key: user_mini_key(&invoked.user),
                row,
                col: GUTTER,
                cols: 2,
                rows: 1,
            });
        }
        let bot = message.actor.bot();
        let name = match message.actor {
            Actor::Bot => self.bot.name.clone(),
            Actor::User(name) => name.to_string(),
        };
        let name_color = if bot { self.bot.color } else { palette::NAME };
        let avatar = if bot && self.bot.color != palette::NAME {
            self.bot.color
        } else {
            palette::avatar(&name)
        };
        let mut rows = Vec::new();
        if message.first && !notice {
            let mut header = vec![palette::span(name.clone(), palette::bold(name_color))];
            if bot {
                header.push(Span::raw(" "));
                header.push(palette::span(
                    format!(" {APP_LABEL} "),
                    palette::bold(palette::WHITE).bg(palette::APP_BG),
                ));
            }
            if let Some(at) = message.at {
                header.push(palette::span(
                    format!("  {}", timestamp(at, self.now, self.ctx.tz)),
                    palette::muted(),
                ));
            }
            if self.ctx.debug_ids
                && let Some(id) = message.kind.id()
            {
                header.push(palette::span(
                    format!("  #{id}"),
                    palette::fg(palette::FAINT),
                ));
            }
            rows.push(Line::from(header));
        }
        let content_width = self
            .ctx
            .width
            .saturating_sub(GUTTER + 1)
            .min(self.ctx.max_content) as usize;
        if message.content.iter().any(|text| text.line.width() > 0) {
            for line in &message.content {
                rows.extend(markdown::wrap_line(line, content_width));
            }
        }
        let avatar_letters: String = if bot {
            self.bot.avatar.chars().take(2).collect()
        } else {
            name.split_whitespace()
                .filter_map(|word| word.chars().next())
                .take(2)
                .flat_map(char::to_uppercase)
                .collect()
        };
        let (top, bottom) = avatar_fallback(&avatar_letters, avatar);
        let gutter = |row: usize| -> Line<'static> {
            if notice {
                return Line::from(" ".repeat(GUTTER as usize));
            }
            let line = match (message.first, row) {
                (true, 0) => Line::from(top.clone()),
                (true, 1) => Line::from(bottom.clone()),
                (false, 0) if self.ctx.debug_ids && message.kind.id().is_some() => {
                    Line::from(Span::styled(
                        format!(
                            "{:>6}  ",
                            format!("#{}", message.kind.id().unwrap_or_default())
                        ),
                        palette::fg(palette::FAINT),
                    ))
                }
                _ => Line::from(" ".repeat(GUTTER as usize)),
            };
            if highlight { with_bar(line) } else { line }
        };
        if message.first && !notice {
            let row = self.rows;
            self.avatar(AvatarPlacement {
                key: AvatarKey {
                    initials: avatar_letters.clone(),
                    color: palette::rgb(avatar),
                },
                row,
                col: 2,
                cols: 4,
                rows: 2,
            });
        }
        let mut row = 0;
        for line in rows {
            let mut spans = gutter(row).spans;
            spans.extend(line.spans);
            self.text(tint(Line::from(spans), self.ctx.width, highlight));
            row += 1;
        }
        let buttons = message.kind.buttons();
        if !buttons.is_empty() {
            let mut spans = gutter(row).spans;
            let mut col = Line::from(spans.clone()).width() as u16;
            for (i, button) in buttons.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                    col += 1;
                }
                let color = button_color(button.style);
                let chip = palette::span(
                    format!("{BUTTON_PAD}{}{BUTTON_PAD}", button.label),
                    palette::bold(palette::WHITE).bg(color),
                );
                let cols = chip.width() as u16;
                self.buttons.push(ButtonPlacement {
                    row: self.rows,
                    col,
                    cols,
                    color,
                    label: button.label.clone(),
                });
                spans.push(chip);
                col += cols;
            }
            self.text(tint(Line::from(spans), self.ctx.width, highlight));
            row += 1;
        }
        for (key, file) in message.files {
            match (self.ctx.image_size)(key) {
                Some((width, height)) => {
                    let (cols, rows) = fit(
                        file.kind,
                        width,
                        height,
                        content_width as u16,
                        self.ctx.font,
                    );
                    self.blocks.push(Block::Image {
                        key,
                        gutter: tint(gutter(row), self.ctx.width, highlight),
                        cols,
                        rows,
                    });
                    self.rows += rows;
                    row += rows as usize;
                }
                None => {
                    let mut spans = gutter(row).spans;
                    spans.push(palette::span(
                        format!("📎 {} (not an image)", file.name),
                        palette::muted(),
                    ));
                    self.text(Line::from(spans));
                    row += 1;
                }
            }
        }
        let reactions = message.kind.reactions();
        if !reactions.is_empty() {
            let pills = reactions
                .iter()
                .map(|reaction| {
                    let border = if reaction.users.iter().any(|u| u == self.ctx.viewer) {
                        palette::BLURPLE
                    } else {
                        palette::PILL_BORDER
                    };
                    (
                        border,
                        format!("{} {} ", reaction.emoji, reaction.users.len()),
                    )
                })
                .chain([(palette::PILL_BORDER, ADD_REACTION_EMOJI.to_string())]);
            // Pill = thin box: `▁` closes the top on the row above, `▏`/`▕` the sides, `▔` the bottom.
            let [mut top, mut middle, mut bottom] = [0, 1, 2].map(|i| gutter(row + i).spans);
            for (i, (border, label)) in pills.enumerate() {
                if i > 0 {
                    for spans in [&mut top, &mut middle, &mut bottom] {
                        spans.push(Span::raw(" "));
                    }
                }
                let inner = palette::span(label, palette::chip(palette::TEXT, palette::PILL_BG));
                let width = inner.width() + 2;
                top.push(palette::span("▁".repeat(width), palette::fg(border)));
                middle.push(palette::span("▏", palette::chip(border, palette::PILL_BG)));
                middle.push(inner);
                middle.push(palette::span("▕", palette::chip(border, palette::PILL_BG)));
                bottom.push(palette::span("▔".repeat(width), palette::fg(border)));
            }
            for spans in [top, middle, bottom] {
                self.text(tint(Line::from(spans), self.ctx.width, highlight));
                row += 1;
            }
        }
        if message.kind.ephemeral() {
            let mut spans = gutter(row).spans;
            spans.push(Span::styled(EPHEMERAL_PREFIX, palette::muted()));
            spans.push(Span::styled(DISMISS_LABEL, palette::fg(palette::LINK)));
            self.text(tint(Line::from(spans), self.ctx.width, highlight));
        }
    }
}

fn button_color(style: ButtonStyle) -> Color {
    match style {
        ButtonStyle::Primary => palette::BUTTON_PRIMARY,
        ButtonStyle::Secondary => palette::BUTTON_SECONDARY,
        ButtonStyle::Success => palette::BUTTON_SUCCESS,
    }
}

fn avatar_fallback(
    letters: &str,
    color: ratatui::style::Color,
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let short: String = letters.chars().take(2).collect();
    let center = format!("{short:^2}");
    let top = vec![
        Span::raw("  "),
        palette::span("▄", palette::fg(color).bg(palette::BG)),
        palette::span(center, palette::bold(palette::WHITE).bg(color)),
        palette::span("▄", palette::fg(color).bg(palette::BG)),
        Span::raw("  "),
    ];
    let bottom = vec![
        Span::raw("  "),
        palette::span("▀", palette::fg(color).bg(palette::BG)),
        palette::span("██", palette::fg(color).bg(palette::BG)),
        palette::span("▀", palette::fg(color).bg(palette::BG)),
        Span::raw("  "),
    ];
    (top, bottom)
}

fn user_initial(user: &str) -> String {
    user.chars()
        .next()
        .map(|c| c.to_uppercase().next().unwrap_or(c))
        .unwrap_or('?')
        .to_string()
}

fn user_mini_key(user: &str) -> AvatarKey {
    AvatarKey {
        initials: user_initial(user),
        color: palette::rgb(palette::avatar(user)),
    }
}

fn timestamp(at: DateTime<Utc>, now: DateTime<Utc>, zone: Zone) -> String {
    let local_now = zone.dt(now);
    let local_at = zone.dt(at);
    let (today, day, time) = (
        local_now.date_naive(),
        local_at.date_naive(),
        local_at.format("%-I:%M %p"),
    );
    if day == today {
        format!("{TODAY_AT}{time}")
    } else if today.checked_sub_days(Days::new(1)) == Some(day) {
        format!("{YESTERDAY_AT}{time}")
    } else {
        format!("{} {time}", local_at.format("%m/%d/%Y"))
    }
}

fn with_bar(mut line: Line<'static>) -> Line<'static> {
    let mut spans = Vec::new();
    let mut done = false;
    for span in line.spans.drain(..) {
        if done || span.content.is_empty() {
            spans.push(span);
            continue;
        }
        let rest: String = span.content.chars().skip(1).collect();
        done = true;
        if !rest.is_empty() {
            spans.push(Span::styled(rest, span.style));
        }
    }
    spans.insert(
        0,
        Span::styled(" ", Style::default().bg(palette::HIGHLIGHT_BAR)),
    );
    Line::from(spans)
}

fn tint(line: Line<'static>, width: u16, highlight: bool) -> Line<'static> {
    if !highlight {
        return line;
    }
    let line = with_bar(line);
    let used = line.width() as u16;
    let mut spans = line.spans;
    if used < width {
        spans.push(Span::styled(
            " ".repeat((width - used) as usize),
            Style::default().bg(palette::HIGHLIGHT_BG),
        ));
    }
    Line::from(spans).style(Style::default().bg(palette::HIGHLIGHT_BG))
}

pub fn fit(kind: FileKind, width: u32, height: u32, max_cols: u16, font: (u16, u16)) -> (u16, u16) {
    let (fw, fh) = (font.0.max(1) as u32, font.1.max(1) as u32);
    let (max_w, max_h) = media::bounds(kind);
    let cap_w = max_w.min(max_cols.max(1) as u32 * fw);
    let mut shown_w = width.min(cap_w);
    let mut shown_h = (height as u64 * shown_w as u64 / width.max(1) as u64).max(1) as u32;
    if shown_h > max_h {
        shown_h = max_h;
        shown_w = (width as u64 * max_h as u64 / height.max(1) as u64).max(1) as u32;
    }
    (
        shown_w.div_ceil(fw).max(1) as u16,
        shown_h.div_ceil(fh).max(1) as u16,
    )
}

pub fn invocation_spans(invocation: &Invocation) -> Vec<Span<'static>> {
    let user = invocation.user.as_str();
    vec![
        Span::raw("   "),
        palette::span("╭──", palette::fg(palette::HOOK)),
        Span::raw("  "),
        palette::span("◖◗", palette::fg(palette::avatar(user)).bg(palette::BG)),
        palette::span(user.to_string(), palette::bold(palette::NAME)),
        palette::span(USED_SEPARATOR, palette::fg(palette::USED)),
        palette::span(
            format!("{COMMAND_ICON} "),
            palette::fg(palette::APP_BG).bg(palette::COMMAND_BG),
        ),
        palette::span(
            format!("{} ", invocation.command()),
            palette::fg(palette::COMMAND_FG).bg(palette::COMMAND_BG),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{
        at, bot_post, click_event, clock, command, feed, feed_with, file, files, invocation,
        layout_blocks, layout_of, layout_texts, link_preview, now, post, post_event, prompt_event,
        reaction,
    };
    use chrono::TimeZone;
    use gym_tracker_bot::core::respond::{Button, ButtonStyle};
    use ratatui::style::{Color, Modifier};

    #[test]
    fn layout_fit_timestamps_and_invocations() {
        let channel = feed_with(&[
            command("Adam", "/gym season end"),
            bot_post(1, "**Szn 3** has ended for <@7>", Vec::new()),
            bot_post(2, "🏁 Wrapped", files(1)),
        ]);
        let expected = [
            "  ─── December 20, 2026 ────".to_string(),
            String::new(),
            format!("   ╭──  ◖◗Adam{USED_SEPARATOR}{COMMAND_ICON} gym season end"),
            format!("  ▄TB▄  Test Bot  {APP_LABEL}   {TODAY_AT}12:05 PM"),
            "  ▀██▀  Szn 3 has ended for".to_string(),
            "        @Jess".to_string(),
            String::new(),
            "        🏁 Wrapped".to_string(),
            "[image 21x6]".to_string(),
        ];
        assert_eq!(
            layout_texts(&channel, "Adam", 30, Some((550, 300))),
            expected
        );
        let mut pending = feed();
        pending.pending = Some(crate::fixture::thinking(
            invocation("/gym season end"),
            Audience::Only("Jess".into()),
        ));
        assert!(
            layout_texts(&pending, "Jess", 60, None)
                .join("\n")
                .contains(THINKING)
        );
        assert!(
            !layout_texts(&pending, "Adam", 60, None)
                .join("\n")
                .contains(THINKING)
        );
        let font = (10, 20);
        for (kind, width, height, cols, want) in [
            (FileKind::Attachment, 500, 1000, 80, (18, 18)),
            (FileKind::Attachment, 854, 338, 80, (55, 11)),
            (FileKind::Attachment, 600, 800, 80, (27, 18)),
            (FileKind::LinkPreview, 600, 800, 80, (23, 15)),
            (FileKind::Attachment, 200, 100, 80, (20, 5)),
            (FileKind::LinkPreview, 200, 100, 80, (20, 5)),
            (FileKind::Attachment, 550, 300, 30, (30, 9)),
            (FileKind::LinkPreview, 600, 800, 20, (20, 14)),
        ] {
            assert_eq!(
                fit(kind, width, height, cols, font),
                want,
                "{kind:?} {width}x{height} in {cols} cols"
            );
        }
        assert_eq!(
            timestamp(now(), now(), Zone::Utc),
            format!("{TODAY_AT}12:05 PM")
        );
        let yesterday = Utc.with_ymd_and_hms(2026, 12, 19, 9, 30, 0).unwrap();
        assert_eq!(
            timestamp(yesterday, now(), Zone::Utc),
            format!("{YESTERDAY_AT}9:30 AM")
        );
        let line = |text: &str| {
            Line::from(invocation_spans(&invocation(text)))
                .to_string()
                .trim_end()
                .to_string()
        };
        assert_eq!(
            line("/gym log push note:big day out"),
            format!("   ╭──  ◖◗Adam{USED_SEPARATOR}{COMMAND_ICON} gym log")
        );
        for (text, want) in [
            (
                "/gym season end include_current_week:false",
                "gym season end",
            ),
            ("/gym season list", "gym season list"),
            ("/gym loa request 1", "gym loa request"),
            ("/gym log push image:bench.png", "gym log"),
            ("/gym log_past pull 2", "gym log_past"),
            ("/gym dispute #3", "gym dispute"),
            ("/gym type add cardio gym", "gym type add"),
            ("/gym config rollover 2", "gym config rollover"),
            ("/gym unregistered arg", "gym unregistered"),
            ("/gym", "gym"),
            ("/dance now", "dance"),
        ] {
            assert_eq!(invocation(text).command(), want, "{text}");
        }
        let mut vote = post("vote", Vec::new());
        vote.react_with = vec!["✅".into(), "❌".into()];
        let vote_feed = feed_with(&[
            post_event(1, gym_tracker_bot::sim::Author::Bot, vote),
            reaction("Jess", "✅", 1, true),
            reaction("Marco", "❌", 1, true),
        ]);
        let rendered = layout_texts(&vote_feed, "Adam", 60, None).join("\n");
        assert!(
            rendered.contains("✅ 2") && rendered.contains("❌ 2"),
            "{rendered}"
        );
    }

    #[test]
    fn command_line_avatar_and_bot_identity() {
        let blocks = layout_blocks(
            &feed_with(&[command("Adam", "/gym log push")]),
            "Adam",
            80,
            None,
        );
        let line = blocks
            .iter()
            .find_map(|block| match block {
                Block::Text(line) if line.to_string().contains("used") => Some(line),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            line.to_string().trim_end(),
            format!("   ╭──  ◖◗Adam{USED_SEPARATOR}{COMMAND_ICON} gym log")
        );
        let span = |text: &str| line.spans.iter().find(|s| s.content == text).unwrap();
        let color = palette::avatar("Adam");
        let avatar = span("◖◗");
        assert_eq!(
            (avatar.style.fg, avatar.style.bg),
            (Some(color), Some(palette::BG))
        );
        let name = span("Adam");
        assert_eq!(name.style.fg, Some(palette::NAME));
        assert!(name.style.add_modifier.contains(Modifier::BOLD));
        let icon = span(&format!("{COMMAND_ICON} "));
        assert_eq!(
            (icon.style.fg, icon.style.bg),
            (Some(palette::APP_BG), Some(palette::COMMAND_BG))
        );
        let path = span("gym log ");
        assert_eq!(
            (path.style.fg, path.style.bg),
            (Some(palette::COMMAND_FG), Some(palette::COMMAND_BG))
        );
        let used = span(USED_SEPARATOR);
        assert_eq!(used.style.fg, Some(palette::USED));
        let hook = span("╭──");
        assert_eq!(hook.style.fg, Some(palette::HOOK));

        let fake = Color::Rgb(0x11, 0x22, 0x33);
        let mut named = feed_with(&[
            command("Adam", "/gym log push"),
            bot_post(1, "hi", Vec::new()),
        ]);
        named.bot = Bot {
            name: "Tester Bot".into(),
            color: fake,
            avatar: "TB".into(),
        };
        let blocks = layout_blocks(&named, "Adam", 80, None);
        let header = blocks
            .iter()
            .find_map(|block| match block {
                Block::Text(line)
                    if line.to_string().contains("Tester Bot")
                        && line.to_string().contains(APP_LABEL) =>
                {
                    Some(line)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            header.to_string().trim_end(),
            format!("  ▄TB▄  Tester Bot  {APP_LABEL}   {TODAY_AT}12:05 PM")
        );
        let span = |text: &str| header.spans.iter().find(|s| s.content == text).unwrap();
        let name = span("Tester Bot");
        assert_eq!(name.style.fg, Some(fake));
        assert!(name.style.add_modifier.contains(Modifier::BOLD));
        let pad = span("▄");
        assert_eq!(
            (pad.style.fg, pad.style.bg),
            (Some(fake), Some(palette::BG))
        );
        let letters = span("TB");
        assert_eq!(
            (letters.style.fg, letters.style.bg),
            (Some(palette::WHITE), Some(fake))
        );
        let badge_text = format!(" {APP_LABEL} ");
        let badge = span(&badge_text);
        assert_eq!(
            badge.style,
            palette::bold(palette::WHITE).bg(palette::APP_BG)
        );

        named.pending = Some(crate::fixture::thinking(
            invocation("/gym season end"),
            Audience::Everyone,
        ));
        let thinking = layout_texts(&named, "Adam", 80, None).join("\n");
        assert!(
            thinking.contains(THINKING) && thinking.contains("Tester Bot"),
            "{thinking}"
        );
    }

    #[test]
    fn attachments_and_link_previews_fit_their_discord_boxes() {
        let mixed = feed_with(&[
            bot_post(1, "🏁 Wrapped", vec![file("wrapped.png", Vec::new())]),
            bot_post(2, "💪 push", vec![link_preview("bench.png", Vec::new())]),
        ]);
        let texts = layout_texts(&mixed, "Adam", 80, Some((600, 800)));
        assert!(texts.contains(&"[image 27x18]".into()), "{texts:?}");
        assert!(texts.contains(&"[image 23x15]".into()), "{texts:?}");
        let tall = |size| {
            let one = feed_with(&[bot_post(
                1,
                "**Weekly Summary**",
                vec![file("weekly_summary.png", Vec::new())],
            )]);
            layout_blocks(&one, "Adam", 80, Some(size))
                .iter()
                .find_map(|block| match block {
                    Block::Image { cols, rows, .. } => Some((*cols, *rows)),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(tall((500, 1000)), (18, 18));
        assert_eq!(tall((854, 338)), (55, 11));
    }

    #[test]
    fn palette_pins_discord_reference_colors() {
        assert_eq!(palette::BG_RGB, [0x08, 0x08, 0x0b]);
        assert_eq!(palette::TEXT_RGB, [0xf1, 0xf1, 0xf3]);
        for (color, rgb) in [
            (palette::TEXT, [0xf1, 0xf1, 0xf3]),
            (palette::MUTED, [0x9b, 0x9c, 0xa2]),
            (palette::NAME, [0xf2, 0xf3, 0xf5]),
            (palette::USED, [0xee, 0xee, 0xf0]),
            (palette::BLURPLE, [0x58, 0x65, 0xf2]),
            (palette::APP_BG, [0x54, 0x6c, 0xeb]),
            (palette::MENTION_BG, [0x18, 0x19, 0x2c]),
            (palette::LINK, [0x00, 0xa8, 0xfc]),
            (palette::HOOK, [0x6c, 0x6d, 0x74]),
            (palette::COMMAND_BG, [0x10, 0x14, 0x29]),
            (palette::COMMAND_FG, [0x7d, 0xae, 0xee]),
            (palette::HIGHLIGHT_BG, [0x11, 0x0e, 0x0e]),
            (palette::HIGHLIGHT_BAR, [0xe7, 0xaf, 0x6a]),
            (palette::PILL_BG, [0x19, 0x19, 0x1d]),
            (palette::PILL_BORDER, [0x4c, 0x4d, 0x52]),
        ] {
            assert_eq!(palette::rgb(color), rgb, "{color:?}");
        }
    }

    #[test]
    fn mentions_viewer_get_gold_bar_warm_tint_and_grouped_spacing() {
        let channel = feed_with(&[
            bot_post(1, "hello <@7>", Vec::new()),
            bot_post(2, "grouped", Vec::new()),
        ]);
        let blocks = layout_blocks(&channel, "Jess", 80, None);
        let line = |needle: &str| {
            blocks
                .iter()
                .find_map(|block| match block {
                    Block::Text(line) if line.to_string().contains(needle) => Some(line),
                    _ => None,
                })
                .unwrap()
        };
        let hi = line("hello @Jess");
        assert_eq!(hi.style.bg, Some(palette::HIGHLIGHT_BG));
        assert_eq!(hi.spans[0].style.bg, Some(palette::HIGHLIGHT_BAR));
        assert_ne!(line("grouped").style.bg, Some(palette::HIGHLIGHT_BG));
        let texts = layout_texts(&channel, "Jess", 80, None);
        let i = texts
            .iter()
            .position(|text| text.contains("hello @Jess"))
            .unwrap();
        assert_eq!(texts[i + 1], "", "grouped messages get a gap");
    }

    #[test]
    fn reaction_pills_have_borders_gap_and_add_button() {
        use unicode_width::UnicodeWidthChar;

        /// One (symbol, style) per terminal cell, wide symbols followed by an empty cell.
        fn cells(block: &Block) -> Vec<(String, Style)> {
            let Block::Text(line) = block else {
                panic!("pill rows are text");
            };
            let mut out = Vec::new();
            for span in &line.spans {
                for ch in span.content.chars() {
                    out.push((ch.to_string(), span.style));
                    for _ in 1..ch.width().unwrap_or(1) {
                        out.push((String::new(), span.style));
                    }
                }
            }
            out
        }

        let mut picture = post("pic", files(1));
        picture.react_with = vec!["🔥".into()];
        let feed = feed_with(&[
            post_event(1, gym_tracker_bot::sim::Author::Bot, picture),
            reaction("Adam", "🔥", 1, true),
        ]);
        let blocks = layout_blocks(&feed, "Adam", 60, Some((550, 300)));
        let image = blocks
            .iter()
            .position(|block| matches!(block, Block::Image { .. }))
            .unwrap();
        let [top, middle, bottom] = [1, 2, 3].map(|i| cells(&blocks[image + i]));
        let text: String = middle.iter().map(|(symbol, _)| symbol.as_str()).collect();
        assert!(text.contains("🔥 2"), "{text}");
        assert!(text.contains(ADD_REACTION_EMOJI), "{text}");
        let mut pills = Vec::new();
        let mut start = None;
        for (col, (symbol, style)) in middle.iter().enumerate() {
            match symbol.as_str() {
                "▏" => start = Some((col, style.fg)),
                "▕" => {
                    let (from, fg) = start.take().expect("pill opens before it closes");
                    assert_eq!(style.fg, fg, "both sides share the border colour");
                    pills.push((from, col + 1, fg));
                }
                _ => {}
            }
        }
        assert_eq!(
            pills.iter().map(|pill| pill.2).collect::<Vec<_>>(),
            [Some(palette::BLURPLE), Some(palette::PILL_BORDER)],
            "own reaction is blurple, add-reaction is grey"
        );
        assert_eq!(pills[1].0, pills[0].1 + 1, "one-cell gap between pills");
        for &(from, to, border) in &pills {
            for col in from..to {
                assert_eq!(middle[col].1.bg, Some(palette::PILL_BG), "fill at {col}");
                for (row, edge) in [(&top, "▁"), (&bottom, "▔")] {
                    assert_eq!(
                        (row[col].0.as_str(), row[col].1.fg),
                        (edge, border),
                        "border closes the pill at {col}"
                    );
                }
            }
            for row in [&top, &bottom] {
                for col in [from - 1, to] {
                    assert!(
                        row.get(col)
                            .is_none_or(|(symbol, _)| symbol.trim().is_empty()),
                        "border stops at the pill edge ({col})"
                    );
                }
            }
        }
    }

    #[test]
    fn content_wraps_at_discord_column_width_and_mobile() {
        let long = format!("{}end", "<@7> ".repeat(30));
        let feed = feed_with(&[bot_post(1, &long, Vec::new())]);
        let names = |id: u64| (id == 7).then(|| "Jess".to_string());
        let sizes = |_: (usize, usize)| None;
        let render = |max_content: u16| {
            let ctx = Ctx {
                viewer: "Adam",
                width: 140,
                resolve: &names,
                image_size: &sizes,
                font: (10, 20),
                tick: 0,
                tz: Zone::Utc,
                max_content,
                debug_ids: false,
            };
            crate::layout::layout(&feed, &ctx)
                .blocks
                .into_iter()
                .filter_map(|block| match block {
                    Block::Text(line) => Some(line),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let desktop = render(DESKTOP_CONTENT);
        let mobile = render(MOBILE_CONTENT);
        let wrapped = |lines: &[Line<'static>]| {
            lines
                .iter()
                .filter(|line| line.to_string().contains("@Jess"))
                .map(|line| line.width().saturating_sub(GUTTER as usize))
                .collect::<Vec<_>>()
        };
        let desktop_lines = wrapped(&desktop);
        let mobile_lines = wrapped(&mobile);
        assert!(desktop_lines.iter().all(|&w| w <= DESKTOP_CONTENT as usize));
        assert!(desktop_lines.iter().any(|&w| w > MOBILE_CONTENT as usize));
        assert!(mobile_lines.iter().all(|&w| w <= MOBILE_CONTENT as usize));
        assert!(mobile_lines.len() > desktop_lines.len());
    }

    #[test]
    fn timezone_day_grouping_ignores_utc_midnight() {
        let at = |day, hour, minute| {
            Utc.with_ymd_and_hms(2026, 12, day, hour, minute, 0)
                .unwrap()
        };
        let feed = feed_with(&[
            clock(at(20, 23, 59)),
            post_event(1, Author::Bot, post("before midnight", Vec::new())),
            clock(at(21, 0, 1)),
            post_event(2, Author::Bot, post("after midnight", Vec::new())),
        ]);
        let resolve = |_: u64| None;
        let sizes = |_: (usize, usize)| None;
        let ctx = Ctx {
            viewer: "Adam",
            width: 100,
            resolve: &resolve,
            image_size: &sizes,
            font: (10, 20),
            tick: 0,
            tz: Zone::parse("-05:00").unwrap(),
            max_content: DESKTOP_CONTENT,
            debug_ids: false,
        };
        let lines: Vec<String> = crate::layout::layout(&feed, &ctx)
            .blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Text(line) => Some(line.to_string()),
                _ => None,
            })
            .collect();
        let joined = lines.join("\n");
        assert!(
            joined.contains("before midnight") && joined.contains("after midnight"),
            "{joined}"
        );
        assert_eq!(
            lines.iter().filter(|line| line.contains(APP_LABEL)).count(),
            1,
            "{joined}"
        );
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("December 20, 2026"))
                .count(),
            1,
            "{joined}"
        );
    }

    #[test]
    fn viewer_timezone_shifts_timestamps_and_day_dividers() {
        let mut feed = feed();
        for (hour, id, text) in [(4u32, 1usize, "first"), (12, 2, "second")] {
            let at = Utc.with_ymd_and_hms(2026, 12, 20, hour, 0, 0).unwrap();
            feed.entries.push(crate::fixture::entry(
                at,
                Body::Reply {
                    invoked: None,
                    reply: crate::fixture::post_reply(id, Author::Bot, text),
                },
            ));
        }
        let resolve = |_: u64| None;
        let sizes = |_: (usize, usize)| None;
        let ctx = Ctx {
            viewer: "Adam",
            width: 100,
            resolve: &resolve,
            image_size: &sizes,
            font: (10, 20),
            tick: 0,
            tz: Zone::parse("-05:00").unwrap(),
            max_content: DESKTOP_CONTENT,
            debug_ids: false,
        };
        let joined = crate::layout::layout(&feed, &ctx)
            .blocks
            .into_iter()
            .filter_map(|block| match block {
                Block::Text(line) => Some(line.to_string().trim_end().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("December 19, 2026"), "{joined}");
        assert!(joined.contains("December 20, 2026"), "{joined}");
        assert!(
            joined.contains(&format!("{YESTERDAY_AT}11:00 PM")),
            "{joined}"
        );
        assert!(joined.contains(&format!("{TODAY_AT}7:00 AM")), "{joined}");
    }

    #[test]
    fn user_author_names_default_to_discord_white() {
        let feed = feed_with(&[post_event(
            1,
            Author::User("Adam".into()),
            post("hello", Vec::new()),
        )]);
        let blocks = layout_blocks(&feed, "Adam", 80, None);
        let line = blocks
            .iter()
            .find_map(|block| match block {
                Block::Text(line) if line.spans.iter().any(|span| span.content == "Adam") => {
                    Some(line)
                }
                _ => None,
            })
            .unwrap();
        let name = line
            .spans
            .iter()
            .find(|span| span.content == "Adam")
            .unwrap();
        assert_eq!(name.style.fg, Some(palette::NAME));
    }

    fn prompt_buttons() -> Vec<Button> {
        vec![
            Button {
                id: "post",
                label: "Post Vote".into(),
                style: ButtonStyle::Primary,
            },
            Button {
                id: "cancel",
                label: "Cancel".into(),
                style: ButtonStyle::Secondary,
            },
            Button {
                id: "weeks",
                label: "2 weeks".into(),
                style: ButtonStyle::Success,
            },
        ]
    }

    #[test]
    fn prompts_render_only_for_their_user_with_button_styles() {
        let feed = feed_with(&[
            command("Adam", "/gym loa request 1"),
            prompt_event(1, "Adam", "Post a leave vote?", prompt_buttons()),
        ]);
        let blocks = layout_blocks(&feed, "Adam", 100, None);
        let texts = layout_texts(&feed, "Adam", 100, None);
        let joined = texts.join("\n");
        assert!(joined.contains("Post a leave vote?"), "{joined}");
        assert!(joined.contains(EPHEMERAL_PREFIX), "{joined}");
        assert!(joined.contains(DISMISS_LABEL), "{joined}");
        let (row, line) = blocks
            .iter()
            .enumerate()
            .find_map(|(row, block)| match block {
                Block::Text(line) if line.to_string().contains("Post Vote") => Some((row, line)),
                _ => None,
            })
            .unwrap();
        let placed = layout_of(&feed, "Adam", 100, None).buttons;
        let expected = [
            ("Post Vote", [0x58, 0x65, 0xf2]),
            ("Cancel", [0x4e, 0x50, 0x58]),
            ("2 weeks", [0x24, 0x80, 0x46]),
        ];
        assert_eq!(placed.len(), expected.len());
        assert_eq!(placed[0].col, GUTTER, "buttons start on the content column");
        for ((label, rgb), button) in expected.into_iter().zip(&placed) {
            assert_eq!(
                (
                    button.label.as_str(),
                    palette::rgb(button.color),
                    button.row
                ),
                (label, rgb, row as u16),
                "{label}"
            );
            let mut col = 0u16;
            let span = line
                .spans
                .iter()
                .find(|span| {
                    let at = col;
                    col += span.width() as u16;
                    at == button.col
                })
                .unwrap_or_else(|| panic!("{label}: no span at its placement"));
            assert_eq!(span.width() as u16, button.cols, "{label}");
            assert_eq!(span.content.trim(), label);
            assert_eq!(span.style.bg.map(palette::rgb), Some(rgb), "{label}");
            assert_eq!(span.style.fg, Some(palette::WHITE), "{label}");
            assert!(span.style.add_modifier.contains(Modifier::BOLD), "{label}");
        }
        assert!(layout_of(&feed, "Jess", 100, None).buttons.is_empty());

        let other = layout_texts(&feed, "Jess", 100, None).join("\n");
        assert!(!other.contains("Post a leave vote?"), "{other}");
        assert!(!other.contains("Post Vote"), "{other}");
        assert!(!other.contains(EPHEMERAL_PREFIX), "{other}");
    }

    #[test]
    fn prompt_timeout_replaces_buttons_and_click_removes_prompt() {
        let before = feed_with(&[
            command("Adam", "/gym loa request 1"),
            prompt_event(1, "Adam", "Confirm?", prompt_buttons()),
        ]);
        assert!(
            layout_texts(&before, "Adam", 100, None)
                .join("\n")
                .contains("Post Vote")
        );
        let timed_out = feed_with(&[
            command("Adam", "/gym loa request 1"),
            prompt_event(1, "Adam", "Confirm?", prompt_buttons()),
            clock(at(20)),
            prompt_event(1, "Adam", "Timed out.", Vec::new()),
        ]);
        let joined = layout_texts(&timed_out, "Adam", 100, None).join("\n");
        assert!(joined.contains("Timed out."), "{joined}");
        assert!(!joined.contains("Confirm?"), "{joined}");
        assert!(!joined.contains("Post Vote"), "{joined}");
        assert!(!joined.contains("Cancel"), "{joined}");
        assert_eq!(
            timed_out
                .entries
                .iter()
                .filter(|entry| matches!(
                    entry.body,
                    Body::Reply {
                        reply: Reply::Prompt { .. },
                        ..
                    }
                ))
                .count(),
            1,
            "timeout edits the same prompt"
        );

        let clicked = feed_with(&[
            command("Adam", "/gym loa request 1"),
            prompt_event(1, "Adam", "Confirm?", prompt_buttons()),
            click_event("Adam", 1, "Post Vote"),
            post_event(2, Author::Bot, post("Vote posted", Vec::new())),
        ]);
        let clicked_text = layout_texts(&clicked, "Adam", 100, None).join("\n");
        assert!(!clicked_text.contains("Confirm?"), "{clicked_text}");
        assert!(!clicked_text.contains("Post Vote"), "{clicked_text}");
        assert!(!clicked_text.contains("gym loa request"), "{clicked_text}");
        assert!(clicked_text.contains("Vote posted"), "{clicked_text}");
    }
}

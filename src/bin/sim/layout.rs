use chrono::{DateTime, Days, NaiveDate, Utc};
use gym_tracker_bot::core::{File, FileKind};
use gym_tracker_bot::sim::Author;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use crate::feed::{
    Audience, Body, Bot, Entry, Feed, Invocation, Pending, Reactions, Reply, starts_group,
};
use crate::markdown::{self, Resolve};
use crate::media;
use crate::palette;
use crate::wrap::wrap;

pub const GUTTER: u16 = 8;
const NO_RESPONSE: &str = "The application did not respond";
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

pub struct Layout {
    pub blocks: Vec<Block>,
    pub avatars: Vec<AvatarPlacement>,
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

    fn ephemeral(&self) -> bool {
        match self {
            Kind::Post { .. } | Kind::Notice => false,
            Kind::Ephemeral => true,
            Kind::Thinking(audience) => !matches!(audience, Audience::Everyone),
        }
    }
}

struct Message<'a> {
    first: bool,
    invoked: Option<&'a Invocation>,
    actor: Actor<'a>,
    at: Option<DateTime<Utc>>,
    content: Vec<Line<'static>>,
    files: Vec<(MediaKey, &'a File)>,
    kind: Kind<'a>,
}

pub fn layout(feed: &Feed, ctx: &Ctx) -> Layout {
    let mut out = Out {
        blocks: Vec::new(),
        avatars: Vec::new(),
        rows: 0,
        ctx,
        now: feed.clock,
        bot: &feed.bot,
    };
    let mut previous: Option<&Entry> = None;
    for entry in feed.entries.iter().filter(|e| e.visible_to(ctx.viewer)) {
        let new_day = previous.is_none_or(|p| p.at.date_naive() != entry.at.date_naive());
        if new_day {
            out.blank();
            out.divider(entry.at.date_naive());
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
                let (actor, content, files, kind, first) = match reply {
                    Reply::Post { id, author, post } => (
                        match author {
                            Author::Bot => Actor::Bot,
                            Author::User(name) => Actor::User(name),
                        },
                        markdown::render(
                            &post.content,
                            palette::fg(palette::TEXT),
                            ctx.resolve,
                            feed.clock,
                        ),
                        post.files
                            .iter()
                            .enumerate()
                            .map(|(i, file)| ((*id, i), file))
                            .collect(),
                        Kind::Post {
                            id: *id,
                            reactions: feed.reactions_on(*id),
                        },
                        new_day || starts_group(previous, entry),
                    ),
                    Reply::Ephemeral { text, .. } if text == NO_RESPONSE => (
                        Actor::Bot,
                        vec![Line::from(palette::span(text.clone(), palette::muted()))],
                        Vec::new(),
                        Kind::Notice,
                        true,
                    ),
                    Reply::Ephemeral { text, .. } => (
                        Actor::Bot,
                        markdown::render(text, palette::fg(palette::TEXT), ctx.resolve, feed.clock),
                        Vec::new(),
                        Kind::Ephemeral,
                        true,
                    ),
                };
                out.message(Message {
                    first,
                    invoked: invoked.as_ref(),
                    actor,
                    at: Some(entry.at),
                    content,
                    files,
                    kind,
                });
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
            content: vec![Line::from(palette::span(
                format!("{dots:<3} {} is thinking…", feed.bot.name),
                palette::fg(palette::MUTED).add_modifier(Modifier::ITALIC),
            ))],
            files: Vec::new(),
            kind: Kind::Thinking(audience.clone()),
        });
    }
    Layout {
        blocks: out.blocks,
        avatars: out.avatars,
    }
}

struct Out<'a> {
    blocks: Vec<Block>,
    avatars: Vec<AvatarPlacement>,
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
        if message.first {
            self.blank();
        }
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
        let name_color = if bot {
            self.bot.color
        } else {
            palette::avatar(&name)
        };
        let avatar = name_color;
        let mut rows = Vec::new();
        if message.first && !notice {
            let mut header = vec![palette::span(name.clone(), palette::bold(name_color))];
            if bot {
                header.push(Span::raw(" "));
                header.push(palette::span(
                    " APP ",
                    palette::bold(palette::WHITE).bg(palette::BLURPLE),
                ));
            }
            if let Some(at) = message.at {
                header.push(palette::span(
                    format!("  {}", timestamp(at, self.now)),
                    palette::muted(),
                ));
            }
            if let Some(id) = message.kind.id() {
                header.push(palette::span(
                    format!("  #{id}"),
                    palette::fg(palette::FAINT),
                ));
            }
            rows.push(Line::from(header));
        }
        let content_width = self.ctx.width.saturating_sub(GUTTER + 1) as usize;
        if message.content.iter().any(|line| line.width() > 0) {
            for line in &message.content {
                rows.extend(wrap(line, content_width));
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
            match (message.first, row) {
                (true, 0) => Line::from(top.clone()),
                (true, 1) => Line::from(bottom.clone()),
                (false, 0) if message.kind.id().is_some() => Line::from(Span::styled(
                    format!(
                        "{:>6}  ",
                        format!("#{}", message.kind.id().unwrap_or_default())
                    ),
                    palette::fg(palette::FAINT),
                )),
                _ => Line::from(" ".repeat(GUTTER as usize)),
            }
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
            self.text(Line::from(spans));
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
                        gutter: gutter(row),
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
            let mut spans = gutter(row).spans;
            for (i, reaction) in reactions.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                }
                let style = if reaction.users.iter().any(|u| u == self.ctx.viewer) {
                    palette::chip(palette::MENTION_FG, palette::CHIP_MINE_BG)
                } else {
                    palette::chip(palette::TEXT, palette::CHIP_BG)
                };
                spans.push(palette::span(
                    format!("{} {} ", reaction.emoji, reaction.users.len()),
                    style,
                ));
            }
            self.text(Line::from(spans));
            row += 1;
        }
        if message.kind.ephemeral() {
            let mut spans = gutter(row).spans;
            spans.push(Span::styled("Only you can see this • ", palette::muted()));
            spans.push(Span::styled("Dismiss message", palette::fg(palette::LINK)));
            self.text(Line::from(spans));
        }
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

fn timestamp(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let (today, day, time) = (now.date_naive(), at.date_naive(), at.format("%-I:%M %p"));
    if day == today {
        format!("Today at {time}")
    } else if today.checked_sub_days(Days::new(1)) == Some(day) {
        format!("Yesterday at {time}")
    } else {
        format!("{} {time}", at.format("%m/%d/%Y"))
    }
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
    let color = palette::avatar(user);
    vec![
        Span::raw("   "),
        palette::span("╭──", palette::fg(palette::DIVIDER)),
        Span::raw("  "),
        palette::span("◖◗", palette::fg(color).bg(palette::BG)),
        palette::span(user.to_string(), palette::bold(color)),
        palette::span(" used ", palette::muted()),
        palette::span("⌗ ", palette::fg(palette::BLURPLE).bg(palette::CHIP_BG)),
        palette::span(
            format!("{} ", invocation.command()),
            palette::fg(palette::LINK).bg(palette::CHIP_BG),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{
        bot_post, command, feed, feed_with, file, files, invocation, layout_blocks, layout_texts,
        link_preview, now, post, post_event, reaction,
    };
    use chrono::TimeZone;
    use ratatui::style::{Color, Modifier};

    #[test]
    fn layout_fit_timestamps_and_invocations() {
        let channel = feed_with(&[
            command("Adam", "/gym season end"),
            bot_post(1, "**Szn 3** has ended for <@7>", Vec::new()),
            bot_post(2, "🏁 Wrapped", files(1)),
        ]);
        let expected = [
            "  ─── December 20, 2026 ────",
            "",
            "   ╭──  ◖◗Adam used ⌗ gym season end",
            "  ▄TB▄  Test Bot  APP   Today at 12:05 PM  #1",
            "  ▀██▀  Szn 3 has ended for",
            "        @Jess",
            "    #2  🏁 Wrapped",
            "[image 21x6]",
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
                .contains("is thinking…")
        );
        assert!(
            !layout_texts(&pending, "Adam", 60, None)
                .join("\n")
                .contains("is thinking…")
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
        assert_eq!(timestamp(now(), now()), "Today at 12:05 PM");
        let yesterday = Utc.with_ymd_and_hms(2026, 12, 19, 9, 30, 0).unwrap();
        assert_eq!(timestamp(yesterday, now()), "Yesterday at 9:30 AM");
        let line = |text: &str| {
            Line::from(invocation_spans(&invocation(text)))
                .to_string()
                .trim_end()
                .to_string()
        };
        assert_eq!(
            line("/gym log push note:big day out"),
            "   ╭──  ◖◗Adam used ⌗ gym log"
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
        assert_eq!(line.to_string().trim_end(), "   ╭──  ◖◗Adam used ⌗ gym log");
        let span = |text: &str| line.spans.iter().find(|s| s.content == text).unwrap();
        let color = palette::avatar("Adam");
        let avatar = span("◖◗");
        assert_eq!(
            (avatar.style.fg, avatar.style.bg),
            (Some(color), Some(palette::BG))
        );
        let name = span("Adam");
        assert_eq!(name.style.fg, Some(color));
        assert!(name.style.add_modifier.contains(Modifier::BOLD));
        let icon = span("⌗ ");
        assert_eq!(
            (icon.style.fg, icon.style.bg),
            (Some(palette::BLURPLE), Some(palette::CHIP_BG))
        );
        let path = span("gym log ");
        assert_eq!(
            (path.style.fg, path.style.bg),
            (Some(palette::LINK), Some(palette::CHIP_BG))
        );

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
                        && line.to_string().contains("APP") =>
                {
                    Some(line)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(
            header.to_string().trim_end(),
            "  ▄TB▄  Tester Bot  APP   Today at 12:05 PM  #1"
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
        let badge = span(" APP ");
        assert_eq!(
            badge.style,
            palette::bold(palette::WHITE).bg(palette::BLURPLE)
        );

        named.pending = Some(crate::fixture::thinking(
            invocation("/gym season end"),
            Audience::Everyone,
        ));
        let thinking = layout_texts(&named, "Adam", 80, None).join("\n");
        assert!(thinking.contains("Tester Bot is thinking…"), "{thinking}");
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
}

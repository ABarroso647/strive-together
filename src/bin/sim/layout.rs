use chrono::{DateTime, Days, NaiveDate, Utc};
use gym_tracker_bot::core::File;
use gym_tracker_bot::sim::Author;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use crate::feed::{
    Audience, BOT_NAME, Body, Entry, Feed, Invocation, Pending, Reactions, Reply, starts_group,
};
use crate::markdown::{self, Resolve};
use crate::media::MAX_WIDTH;
use crate::palette;
use crate::wrap::wrap;

pub const GUTTER: u16 = 7;
/// Post id and attachment index.
pub type MediaKey = (usize, usize);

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

impl<'a> Actor<'a> {
    fn name(self) -> &'a str {
        match self {
            Actor::Bot => BOT_NAME,
            Actor::User(name) => name,
        }
    }

    fn bot(self) -> bool {
        matches!(self, Actor::Bot)
    }
}

struct Stamp {
    at: DateTime<Utc>,
    now: DateTime<Utc>,
}

enum Kind<'a> {
    Post {
        id: usize,
        reactions: &'a [Reactions],
    },
    Ephemeral,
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
            Kind::Post { .. } => false,
            Kind::Ephemeral => true,
            Kind::Thinking(audience) => !matches!(audience, Audience::Everyone),
        }
    }
}

struct Message<'a> {
    first: bool,
    invoked: Option<&'a Invocation>,
    actor: Actor<'a>,
    at: Option<Stamp>,
    content: Vec<Line<'static>>,
    files: Vec<(MediaKey, &'a File)>,
    kind: Kind<'a>,
}

pub fn layout(feed: &Feed, ctx: &Ctx) -> Vec<Block> {
    let mut out = Out {
        blocks: Vec::new(),
        ctx,
    };
    let mut previous: Option<&Entry> = None;
    for entry in feed.entries.iter().filter(|e| e.visible_to(ctx.viewer)) {
        let new_day = previous.is_none_or(|p| p.at.date_naive() != entry.at.date_naive());
        if new_day {
            out.blank();
            out.divider(entry.at.date_naive());
        }
        let at = Some(Stamp {
            at: entry.at,
            now: feed.clock,
        });
        match &entry.body {
            Body::Command(invocation) => {
                out.blank();
                let mut spans = vec![Span::raw(" ".repeat(GUTTER as usize))];
                spans.extend(invocation_spans(invocation));
                out.text(Line::from(spans));
            }
            Body::Reply { invoked, reply } => {
                let (actor, content, files, kind, first) = match reply {
                    Reply::Post { id, author, post } => (
                        match author {
                            Author::Bot => Actor::Bot,
                            Author::User(name) => Actor::User(name),
                        },
                        markdown::render(&post.content, palette::fg(palette::TEXT), ctx.resolve),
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
                    Reply::Ephemeral { text, .. } => (
                        Actor::Bot,
                        markdown::render(text, palette::fg(palette::TEXT), ctx.resolve),
                        Vec::new(),
                        Kind::Ephemeral,
                        true,
                    ),
                };
                out.message(Message {
                    first,
                    invoked: invoked.as_ref(),
                    actor,
                    at,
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
            content: vec![Line::from(Span::styled(
                format!("{dots:<3} {BOT_NAME} is thinking…"),
                palette::fg(palette::MUTED).add_modifier(Modifier::ITALIC),
            ))],
            files: Vec::new(),
            kind: Kind::Thinking(audience.clone()),
        });
    }
    out.blocks
}

struct Out<'a> {
    blocks: Vec<Block>,
    ctx: &'a Ctx<'a>,
}

impl Out<'_> {
    fn text(&mut self, line: Line<'static>) {
        self.blocks.push(Block::Text(line));
    }

    fn blank(&mut self) {
        if self.blocks.last() != Some(&Block::Text(Line::default())) && !self.blocks.is_empty() {
            self.text(Line::default());
        }
    }

    fn divider(&mut self, date: NaiveDate) {
        let label = format!(" {} ", date.format("%B %-d, %Y"));
        let width = self.ctx.width.saturating_sub(4) as usize;
        let side = width.saturating_sub(label.chars().count()) / 2;
        let line = palette::fg(palette::DIVIDER);
        self.text(Line::from(vec![
            Span::raw("  "),
            Span::styled("─".repeat(side), line),
            Span::styled(label.clone(), palette::bold(palette::MUTED)),
            Span::styled(
                "─".repeat(width.saturating_sub(side + label.chars().count())),
                line,
            ),
        ]));
    }

    fn message(&mut self, message: Message) {
        if message.first {
            self.blank();
        }
        if let Some(invoked) = message.invoked {
            let mut spans = vec![Span::styled("   ╭── ", palette::fg(palette::DIVIDER))];
            spans.extend(invocation_spans(invoked));
            self.text(Line::from(spans));
        }
        let name = message.actor.name();
        let avatar_color = if message.actor.bot() {
            palette::BLURPLE
        } else {
            palette::avatar(name)
        };
        let mut rows: Vec<Line<'static>> = Vec::new();
        if message.first {
            let mut header = vec![Span::styled(name.to_string(), palette::bold(palette::NAME))];
            if message.actor.bot() {
                header.push(Span::raw(" "));
                header.push(Span::styled(
                    " APP ",
                    palette::bold(palette::WHITE).bg(palette::BLURPLE),
                ));
            }
            if let Some(stamp) = &message.at {
                header.push(Span::styled(
                    format!("  {}", timestamp(stamp.at, stamp.now)),
                    palette::muted(),
                ));
            }
            if let Some(id) = message.kind.id() {
                header.push(Span::styled(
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
        let gutter = |row: usize| -> Line<'static> {
            match (message.first, row) {
                (true, 0) => Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        initials(name),
                        palette::bold(palette::WHITE).bg(avatar_color),
                    ),
                    Span::raw("  "),
                ]),
                (true, 1) => Line::from(vec![
                    Span::raw(" "),
                    Span::styled("▀▀▀▀", palette::fg(avatar_color)),
                    Span::raw("  "),
                ]),
                (false, 0) if message.kind.id().is_some() => Line::from(Span::styled(
                    format!(
                        "{:>5}  ",
                        format!("#{}", message.kind.id().unwrap_or_default())
                    ),
                    palette::fg(palette::FAINT),
                )),
                _ => Line::from(" ".repeat(GUTTER as usize)),
            }
        };
        let mut row = 0;
        for line in rows {
            let mut spans = gutter(row).spans;
            spans.extend(line.spans);
            self.text(Line::from(spans));
            row += 1;
        }
        for (key, file) in message.files {
            match (self.ctx.image_size)(key) {
                Some((w, h)) => {
                    let (cols, rows) = fit(w, h, content_width as u16, self.ctx.font);
                    self.blocks.push(Block::Image {
                        key,
                        gutter: gutter(row),
                        cols,
                        rows,
                    });
                    row += rows as usize;
                }
                None => {
                    let mut spans = gutter(row).spans;
                    spans.push(Span::styled(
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
                spans.push(Span::styled(
                    format!(" {} {} ", reaction.emoji, reaction.users.len()),
                    style,
                ));
            }
            self.text(Line::from(spans));
            row += 1;
        }
        if message.kind.ephemeral() {
            let mut spans = gutter(row).spans;
            spans.push(Span::styled("👁 Only you can see this • ", palette::muted()));
            spans.push(Span::styled("Dismiss message", palette::fg(palette::LINK)));
            self.text(Line::from(spans));
        }
    }
}

fn initials(name: &str) -> String {
    let letters: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    format!("{letters:^4}")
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

/// Columns and rows an image takes when scaled like a Discord inline preview.
pub fn fit(width: u32, height: u32, max_cols: u16, font: (u16, u16)) -> (u16, u16) {
    let (fw, fh) = (font.0.max(1) as u32, font.1.max(1) as u32);
    let shown_w = width.clamp(1, MAX_WIDTH.min(max_cols.max(1) as u32 * fw));
    let shown_h = (height as u64 * shown_w as u64 / width.max(1) as u64).max(1) as u32;
    (
        shown_w.div_ceil(fw).max(1) as u16,
        shown_h.div_ceil(fh).max(1) as u16,
    )
}

pub fn invocation_spans(invocation: &Invocation) -> Vec<Span<'static>> {
    let line = invocation.line.trim();
    let mut path = String::new();
    let mut options: Vec<(&str, String)> = Vec::new();
    for token in line.strip_prefix('/').unwrap_or(line).split_whitespace() {
        let option = token.split_once(':').filter(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        match (option, options.last_mut()) {
            (Some((name, value)), _) => options.push((name, value.to_string())),
            (None, Some((_, value))) => {
                value.push(' ');
                value.push_str(token);
            }
            (None, None) => {
                if !path.is_empty() {
                    path.push(' ');
                }
                path.push_str(token);
            }
        }
    }
    let muted = palette::muted();
    let mut spans = vec![
        Span::styled(invocation.user.clone(), palette::bold(palette::NAME)),
        Span::styled(" used ", muted),
        Span::styled(format!("/{path}"), palette::fg(palette::LINK)),
    ];
    for (name, value) in options {
        let value = match value.as_str() {
            "true" => "True".to_string(),
            "false" => "False".to_string(),
            _ => value,
        };
        spans.push(Span::styled(format!(" {name}: {value}"), muted));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::steps;
    use crate::fixture::{bot_post, command, feed, files, now};
    use chrono::TimeZone;

    fn texts(feed: &Feed, viewer: &str, width: u16) -> Vec<String> {
        let resolve = |id: u64| (id == 7).then(|| "Jess".to_string());
        let size = |_: MediaKey| Some((550, 300));
        let ctx = Ctx {
            viewer,
            width,
            resolve: &resolve,
            image_size: &size,
            font: (10, 20),
            tick: 0,
        };
        layout(feed, &ctx)
            .iter()
            .map(|b| match b {
                Block::Text(line) => line.to_string().trim_end().to_string(),
                Block::Image { cols, rows, .. } => format!("[image {cols}x{rows}]"),
            })
            .collect()
    }

    #[test]
    fn groups_posts_with_exact_layout_and_respects_pending_audience() {
        let mut channel = feed();
        for step in steps(&[
            command("Adam", "/gym season end"),
            bot_post(1, "**Szn 3** has ended for <@7>", Vec::new()),
            bot_post(2, "🏁 Wrapped", files(1)),
        ]) {
            channel.apply(&step);
        }
        let got = texts(&channel, "Adam", 30);
        assert_eq!(
            got,
            [
                "  ─── December 20, 2026 ────",
                "",
                "   ╭── Adam used /gym season end",
                "  ST   Strive Together  APP   Today at 12:05 PM  #1",
                " ▀▀▀▀  Szn 3 has ended for",
                "       @Jess",
                "   #2  🏁 Wrapped",
                "[image 22x6]",
            ]
        );
        let mut pending = crate::fixture::feed();
        pending.pending = Some(Pending::Thinking {
            invoked: Invocation {
                user: "Jess".into(),
                line: "/gym season end".into(),
            },
            audience: Audience::Only("Jess".into()),
        });
        let jess = texts(&pending, "Jess", 60).join("\n");
        let adam = texts(&pending, "Adam", 60).join("\n");
        assert!(
            jess.contains("Strive Together is thinking…") && jess.contains("Only you can see this")
        );
        assert!(!adam.contains("is thinking"));
    }

    #[test]
    fn caps_images_formats_timestamps_and_invocations() {
        assert_eq!(fit(1100, 600, 200, (10, 20)), (55, 15));
        assert_eq!(fit(550, 300, 30, (10, 20)), (30, 9));
        assert_eq!(fit(100, 40, 200, (10, 20)), (10, 2));
        let now = now();
        assert_eq!(timestamp(now, now), "Today at 12:05 PM");
        let yesterday = Utc.with_ymd_and_hms(2026, 12, 19, 9, 30, 0).unwrap();
        assert_eq!(timestamp(yesterday, now), "Yesterday at 9:30 AM");
        let earlier = Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap();
        assert_eq!(timestamp(earlier, now), "12/13/2026 12:00 PM");
        let line = |text: &str| {
            Line::from(invocation_spans(&Invocation {
                user: "Adam".into(),
                line: text.into(),
            }))
            .to_string()
        };
        assert_eq!(
            line("/gym season end include_current_week:false"),
            "Adam used /gym season end include_current_week: False"
        );
        assert_eq!(
            line("/gym log push note:big day out"),
            "Adam used /gym log push note: big day out"
        );
        assert_eq!(line("/time +7d"), "Adam used /time +7d");
    }
}

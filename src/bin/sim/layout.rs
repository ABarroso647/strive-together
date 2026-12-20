use chrono::{DateTime, Days, NaiveDate, Utc};
use gym_tracker_bot::core::File;
use gym_tracker_bot::sim::Author;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::feed::{BOT_NAME, Body, Entry, Feed, Invocation, Pending, Reactions, starts_group};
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
        match &entry.body {
            Body::Command(invocation) => {
                out.blank();
                let mut spans = vec![Span::raw(" ".repeat(GUTTER as usize))];
                spans.extend(invocation_spans(invocation));
                out.text(Line::from(spans));
            }
            Body::Post {
                invoked,
                id,
                author,
                post,
            } => {
                let name = match author {
                    Author::Bot => BOT_NAME,
                    Author::User(name) => name.as_str(),
                };
                out.message(Message {
                    first: new_day || starts_group(previous, entry),
                    invoked: invoked.as_ref(),
                    name,
                    bot: matches!(author, Author::Bot),
                    at: Some(Stamp {
                        at: entry.at,
                        now: feed.clock,
                    }),
                    content: markdown::render(
                        &post.content,
                        Style::default().fg(palette::TEXT),
                        ctx.resolve,
                    ),
                    files: post
                        .files
                        .iter()
                        .enumerate()
                        .map(|(i, f)| ((*id, i), f))
                        .collect(),
                    reactions: feed.reactions_on(*id),
                    ephemeral: false,
                    id: Some(*id),
                });
            }
            Body::Ephemeral { invoked, text, .. } => out.message(Message {
                first: true,
                invoked: invoked.as_ref(),
                name: BOT_NAME,
                bot: true,
                at: Some(Stamp {
                    at: entry.at,
                    now: feed.clock,
                }),
                content: markdown::render(text, Style::default().fg(palette::TEXT), ctx.resolve),
                files: Vec::new(),
                reactions: &[],
                ephemeral: true,
                id: None,
            }),
        }
        previous = Some(entry);
    }
    if let Some(Pending::Thinking { invoked, only_for }) = &feed.pending
        && only_for.as_deref().is_none_or(|user| user == ctx.viewer)
    {
        let dots = "•".repeat(ctx.tick % 3 + 1);
        out.message(Message {
            first: true,
            invoked: Some(invoked),
            name: BOT_NAME,
            bot: true,
            at: None,
            content: vec![Line::from(Span::styled(
                format!("{dots:<3} {BOT_NAME} is thinking…"),
                Style::default()
                    .fg(palette::MUTED)
                    .add_modifier(Modifier::ITALIC),
            ))],
            files: Vec::new(),
            reactions: &[],
            ephemeral: only_for.is_some(),
            id: None,
        });
    }
    out.blocks
}

struct Stamp {
    at: DateTime<Utc>,
    now: DateTime<Utc>,
}

struct Message<'a> {
    first: bool,
    invoked: Option<&'a Invocation>,
    name: &'a str,
    bot: bool,
    at: Option<Stamp>,
    content: Vec<Line<'static>>,
    files: Vec<(MediaKey, &'a File)>,
    reactions: &'a [Reactions],
    ephemeral: bool,
    id: Option<usize>,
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
        if !self.blocks.is_empty() && self.blocks.last() != Some(&Block::Text(Line::default())) {
            self.text(Line::default());
        }
    }

    fn divider(&mut self, date: NaiveDate) {
        let label = format!(" {} ", date.format("%B %-d, %Y"));
        let width = self.ctx.width.saturating_sub(4) as usize;
        let side = width.saturating_sub(label.chars().count()) / 2;
        let rule = Style::default().fg(palette::DIVIDER);
        self.text(Line::from(vec![
            Span::raw("  "),
            Span::styled("─".repeat(side), rule),
            Span::styled(
                label.clone(),
                Style::default()
                    .fg(palette::MUTED)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "─".repeat(width.saturating_sub(side + label.chars().count())),
                rule,
            ),
        ]));
    }

    fn message(&mut self, message: Message) {
        if message.first {
            self.blank();
        }
        if let Some(invoked) = message.invoked {
            let mut spans = vec![Span::styled(
                "   ╭── ",
                Style::default().fg(palette::DIVIDER),
            )];
            spans.extend(invocation_spans(invoked));
            self.text(Line::from(spans));
        }
        let avatar_color = if message.bot {
            palette::BLURPLE
        } else {
            palette::avatar(message.name)
        };
        let mut rows: Vec<Line<'static>> = Vec::new();
        if message.first {
            let mut header = vec![Span::styled(
                message.name.to_string(),
                Style::default()
                    .fg(palette::NAME)
                    .add_modifier(Modifier::BOLD),
            )];
            if message.bot {
                header.push(Span::raw(" "));
                header.push(Span::styled(
                    " APP ",
                    Style::default()
                        .fg(palette::WHITE)
                        .bg(palette::BLURPLE)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if let Some(stamp) = &message.at {
                header.push(Span::styled(
                    format!("  {}", timestamp(stamp.at, stamp.now)),
                    Style::default().fg(palette::MUTED),
                ));
            }
            if let Some(id) = message.id {
                header.push(Span::styled(
                    format!("  #{id}"),
                    Style::default().fg(palette::FAINT),
                ));
            }
            rows.push(Line::from(header));
        }
        let content_width = self.ctx.width.saturating_sub(GUTTER + 1) as usize;
        let has_text = message.content.iter().any(|line| line.width() > 0);
        if has_text {
            for line in &message.content {
                rows.extend(wrap(line, content_width));
            }
        }
        let gutter = |row: usize| -> Line<'static> {
            match (message.first, row) {
                (true, 0) => Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        initials(message.name),
                        Style::default()
                            .fg(palette::WHITE)
                            .bg(avatar_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("  "),
                ]),
                (true, 1) => Line::from(vec![
                    Span::raw(" "),
                    Span::styled("▀▀▀▀", Style::default().fg(avatar_color)),
                    Span::raw("  "),
                ]),
                (false, 0) if message.id.is_some() => Line::from(Span::styled(
                    format!("{:>5}  ", format!("#{}", message.id.unwrap_or_default())),
                    Style::default().fg(palette::FAINT),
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
                        Style::default().fg(palette::MUTED),
                    ));
                    self.text(Line::from(spans));
                    row += 1;
                }
            }
        }
        if !message.reactions.is_empty() {
            let mut spans = gutter(row).spans;
            for (i, reaction) in message.reactions.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                }
                let mine = reaction.users.iter().any(|u| u == self.ctx.viewer);
                let style = if mine {
                    Style::default()
                        .fg(palette::MENTION_FG)
                        .bg(palette::CHIP_MINE_BG)
                } else {
                    Style::default().fg(palette::TEXT).bg(palette::CHIP_BG)
                };
                spans.push(Span::styled(
                    format!(" {} {} ", reaction.emoji, reaction.users.len()),
                    style,
                ));
            }
            self.text(Line::from(spans));
            row += 1;
        }
        if message.ephemeral {
            let mut spans = gutter(row).spans;
            spans.push(Span::styled(
                "👁 Only you can see this • ",
                Style::default().fg(palette::MUTED),
            ));
            spans.push(Span::styled(
                "Dismiss message",
                Style::default().fg(palette::LINK),
            ));
            self.text(Line::from(spans));
        }
    }
}

fn initials(name: &str) -> String {
    let letters: String = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    format!("{letters:^4}")
}

fn timestamp(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let today = now.date_naive();
    let day = at.date_naive();
    let time = at.format("%-I:%M %p");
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
    let max_px = MAX_WIDTH.min(max_cols.max(1) as u32 * fw);
    let shown_w = width.clamp(1, max_px);
    let shown_h = (height as u64 * shown_w as u64 / width.max(1) as u64).max(1) as u32;
    (
        shown_w.div_ceil(fw).max(1) as u16,
        shown_h.div_ceil(fh).max(1) as u16,
    )
}

pub fn invocation_spans(invocation: &Invocation) -> Vec<Span<'static>> {
    let line = invocation.line.trim();
    let line = line.strip_prefix('/').unwrap_or(line);
    let mut path = Vec::new();
    let mut options: Vec<(String, String)> = Vec::new();
    for token in line.split_whitespace() {
        let option = token.split_once(':').filter(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        match (option, options.last_mut()) {
            (Some((name, value)), _) => options.push((name.to_string(), value.to_string())),
            (None, Some((_, value))) => {
                value.push(' ');
                value.push_str(token);
            }
            (None, None) => path.push(token),
        }
    }
    let muted = Style::default().fg(palette::MUTED);
    let mut spans = vec![
        Span::styled(
            invocation.user.clone(),
            Style::default()
                .fg(palette::NAME)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" used ", muted),
        Span::styled(
            format!("/{}", path.join(" ")),
            Style::default().fg(palette::LINK),
        ),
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
    use chrono::TimeZone;
    use gym_tracker_bot::core::Post;
    use gym_tracker_bot::sim::Event;

    fn line_text(invocation: &str) -> String {
        Line::from(invocation_spans(&Invocation {
            user: "Adam".into(),
            line: invocation.into(),
        }))
        .to_string()
    }

    #[test]
    fn invocations_read_like_discord() {
        assert_eq!(
            line_text("/gym season end include_current_week:false"),
            "Adam used /gym season end include_current_week: False"
        );
        assert_eq!(
            line_text("/gym log push note:big day out"),
            "Adam used /gym log push note: big day out"
        );
        assert_eq!(line_text("/time +7d"), "Adam used /time +7d");
    }

    #[test]
    fn images_fit_discord_width_and_terminal_width() {
        assert_eq!(fit(1100, 600, 200, (10, 20)), (55, 15));
        assert_eq!(fit(550, 300, 30, (10, 20)), (30, 9));
        assert_eq!(fit(100, 40, 200, (10, 20)), (10, 2));
    }

    #[test]
    fn timestamps_are_relative_to_the_sim_clock() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();
        assert_eq!(timestamp(now, now), "Today at 12:05 PM");
        assert_eq!(
            timestamp(Utc.with_ymd_and_hms(2026, 12, 19, 9, 30, 0).unwrap(), now),
            "Yesterday at 9:30 AM"
        );
        assert_eq!(
            timestamp(Utc.with_ymd_and_hms(2026, 12, 13, 12, 0, 0).unwrap(), now),
            "12/13/2026 12:00 PM"
        );
    }

    fn texts(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .map(|b| match b {
                Block::Text(line) => line.to_string().trim_end().to_string(),
                Block::Image { cols, rows, .. } => format!("[image {cols}x{rows}]"),
            })
            .collect()
    }

    #[test]
    fn grouped_bot_posts_share_one_header_and_wrap_to_width() {
        let now = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();
        let mut feed = Feed::new(now);
        let post = |content: &str, files: usize| Post {
            content: content.into(),
            files: (0..files)
                .map(|i| File {
                    name: format!("{i}.png"),
                    bytes: Vec::new(),
                })
                .collect(),
            react_with: Vec::new(),
        };
        for step in steps(&[
            Event::Command {
                user: "Adam".into(),
                line: "/gym season end".into(),
            },
            Event::Post {
                id: 1,
                author: gym_tracker_bot::sim::Author::Bot,
                post: post("**Szn 3** has ended for <@7>", 0),
            },
            Event::Post {
                id: 2,
                author: gym_tracker_bot::sim::Author::Bot,
                post: post("🏁 Wrapped", 1),
            },
        ]) {
            feed.apply(&step);
        }
        let resolve = |id: u64| (id == 7).then(|| "Jess".to_string());
        let size = |_: MediaKey| Some((550, 300));
        let blocks = layout(
            &feed,
            &Ctx {
                viewer: "Adam",
                width: 30,
                resolve: &resolve,
                image_size: &size,
                font: (10, 20),
                tick: 0,
            },
        );
        assert_eq!(
            texts(&blocks),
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
    }
}

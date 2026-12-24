use chrono::{DateTime, Days, NaiveDate, Utc};
use gym_tracker_bot::core::File;
use gym_tracker_bot::sim::Author;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use crate::feed::{
    Audience, BOT_NAME, Entry, Feed, Invocation, Pending, Reactions, Reply, Step, starts_group,
};
use crate::markdown::{self, Resolve};
use crate::media::MAX_WIDTH;
use crate::palette;
use crate::wrap::wrap;

pub const GUTTER: u16 = 7;
pub type MediaKey = (usize, usize);

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(Line<'static>),
    Image(MediaKey, Line<'static>, u16, u16),
}

impl Block {
    pub fn height(&self) -> u16 {
        match self {
            Block::Text(_) => 1,
            Block::Image(_, _, _, rows) => *rows,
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

struct Message<'a> {
    first: bool,
    invoked: Option<&'a Invocation>,
    name: &'a str,
    bot: bool,
    at: Option<DateTime<Utc>>,
    content: Vec<Line<'static>>,
    files: Vec<(MediaKey, &'a File)>,
    id: Option<usize>,
    reactions: &'a [Reactions],
    ephemeral: bool,
}

pub fn layout(feed: &Feed, ctx: &Ctx) -> Vec<Block> {
    let mut out = Out {
        blocks: Vec::new(),
        ctx,
        now: feed.clock,
    };
    let mut previous: Option<&Entry> = None;
    for entry in feed.entries.iter().filter(|e| e.visible_to(ctx.viewer)) {
        let new_day = previous.is_none_or(|p| p.0.date_naive() != entry.0.date_naive());
        if new_day {
            out.blank();
            out.divider(entry.0.date_naive());
        }
        match &entry.1 {
            Step::Command(invocation) => {
                out.blank();
                let mut spans = vec![Span::raw(" ".repeat(GUTTER as usize))];
                spans.extend(invocation_spans(invocation));
                out.text(Line::from(spans));
            }
            Step::Reply(invoked, reply) => {
                let (name, bot, content, files, id, reactions, ephemeral, first) = match reply {
                    Reply::Post(id, author, post) => {
                        let (name, bot) = match author {
                            Author::Bot => (BOT_NAME, true),
                            Author::User(name) => (name.as_str(), false),
                        };
                        (
                            name,
                            bot,
                            markdown::render(
                                &post.content,
                                palette::fg(palette::TEXT),
                                ctx.resolve,
                            ),
                            post.files
                                .iter()
                                .enumerate()
                                .map(|(i, file)| ((*id, i), file))
                                .collect(),
                            Some(*id),
                            feed.reactions_on(*id),
                            false,
                            new_day || starts_group(previous, entry),
                        )
                    }
                    Reply::Ephemeral(_, text) => (
                        BOT_NAME,
                        true,
                        markdown::render(text, palette::fg(palette::TEXT), ctx.resolve),
                        Vec::new(),
                        None,
                        &[] as &[Reactions],
                        true,
                        true,
                    ),
                };
                out.message(Message {
                    first,
                    invoked: invoked.as_ref(),
                    name,
                    bot,
                    at: Some(entry.0),
                    content,
                    files,
                    id,
                    reactions,
                    ephemeral,
                });
            }
            _ => {}
        }
        previous = Some(entry);
    }
    if let Some(Pending::Thinking(invoked, audience)) = &feed.pending
        && audience.visible_to(ctx.viewer)
    {
        let dots = "•".repeat(ctx.tick % 3 + 1);
        out.message(Message {
            first: true,
            invoked: Some(invoked),
            name: BOT_NAME,
            bot: true,
            at: None,
            content: vec![Line::from(palette::span(
                format!("{dots:<3} {BOT_NAME} is thinking…"),
                palette::fg(palette::MUTED).add_modifier(Modifier::ITALIC),
            ))],
            files: Vec::new(),
            id: None,
            reactions: &[],
            ephemeral: matches!(audience, Audience::Only(_)),
        });
    }
    out.blocks
}

struct Out<'a> {
    blocks: Vec<Block>,
    ctx: &'a Ctx<'a>,
    now: DateTime<Utc>,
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
        if message.first {
            self.blank();
        }
        if let Some(invoked) = message.invoked {
            let mut spans = vec![Span::styled("   ╭── ", palette::fg(palette::DIVIDER))];
            spans.extend(invocation_spans(invoked));
            self.text(Line::from(spans));
        }
        let avatar = if message.bot {
            palette::BLURPLE
        } else {
            palette::avatar(message.name)
        };
        let mut rows = Vec::new();
        if message.first {
            let mut header = vec![palette::span(
                message.name.to_string(),
                palette::bold(palette::NAME),
            )];
            if message.bot {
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
            if let Some(id) = message.id {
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
        let gutter = |row: usize| -> Line<'static> {
            match (message.first, row) {
                (true, 0) => Line::from(vec![
                    Span::raw(" "),
                    Span::styled(
                        initials(message.name),
                        palette::bold(palette::WHITE).bg(avatar),
                    ),
                    Span::raw("  "),
                ]),
                (true, 1) => Line::from(vec![
                    Span::raw(" "),
                    Span::styled("▀▀▀▀", palette::fg(avatar)),
                    Span::raw("  "),
                ]),
                (false, 0) if message.id.is_some() => Line::from(Span::styled(
                    format!("{:>5}  ", format!("#{}", message.id.unwrap_or_default())),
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
                Some((width, height)) => {
                    let (cols, rows) = fit(width, height, content_width as u16, self.ctx.font);
                    self.blocks.push(Block::Image(key, gutter(row), cols, rows));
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
        if !message.reactions.is_empty() {
            let mut spans = gutter(row).spans;
            for (i, reaction) in message.reactions.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                }
                let style = if reaction.1.iter().any(|u| u == self.ctx.viewer) {
                    palette::chip(palette::MENTION_FG, palette::CHIP_MINE_BG)
                } else {
                    palette::chip(palette::TEXT, palette::CHIP_BG)
                };
                spans.push(palette::span(
                    format!(" {} {} ", reaction.0, reaction.1.len()),
                    style,
                ));
            }
            self.text(Line::from(spans));
            row += 1;
        }
        if message.ephemeral {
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
    let line = invocation.1.trim();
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
        palette::span(invocation.0.clone(), palette::bold(palette::NAME)),
        palette::span(" used ", muted),
        palette::span(format!("/{path}"), palette::fg(palette::LINK)),
    ];
    for (name, value) in options {
        let value = match value.as_str() {
            "true" => "True".to_string(),
            "false" => "False".to_string(),
            _ => value,
        };
        spans.push(palette::span(format!(" {name}: {value}"), muted));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{
        bot_post, command, feed, feed_with, files, invocation, layout_texts, now,
    };
    use chrono::TimeZone;

    #[test]
    fn groups_posts_with_exact_layout_and_pending_audience() {
        let channel = feed_with(&[
            command("Adam", "/gym season end"),
            bot_post(1, "**Szn 3** has ended for <@7>", Vec::new()),
            bot_post(2, "🏁 Wrapped", files(1)),
        ]);
        let expected = [
            "  ─── December 20, 2026 ────",
            "",
            "   ╭── Adam used /gym season end",
            "  ST   Strive Together  APP   Today at 12:05 PM  #1",
            " ▀▀▀▀  Szn 3 has ended for",
            "       @Jess",
            "   #2  🏁 Wrapped",
            "[image 22x6]",
        ];
        assert_eq!(
            layout_texts(&channel, "Adam", 30, Some((550, 300))),
            expected
        );
        let mut pending = feed();
        pending.pending = Some(Pending::Thinking(
            invocation("/gym season end"),
            Audience::Only("Jess".into()),
        ));
        for (viewer, visible) in [("Jess", true), ("Adam", false)] {
            let text = layout_texts(&pending, viewer, 60, None).join("\n");
            assert_eq!(text.contains("is thinking…"), visible, "{viewer}");
            assert_eq!(text.contains("Only you can see this"), visible, "{viewer}");
        }
    }

    #[test]
    fn caps_images_formats_timestamps_and_invocations() {
        assert_eq!(fit(1100, 600, 200, (10, 20)), (55, 15));
        assert_eq!(fit(550, 300, 30, (10, 20)), (30, 9));
        assert_eq!(fit(100, 40, 200, (10, 20)), (10, 2));
        let now = now();
        let ts = |day, hour, minute| {
            Utc.with_ymd_and_hms(2026, 12, day, hour, minute, 0)
                .unwrap()
        };
        assert_eq!(timestamp(now, now), "Today at 12:05 PM");
        assert_eq!(timestamp(ts(19, 9, 30), now), "Yesterday at 9:30 AM");
        assert_eq!(timestamp(ts(13, 12, 0), now), "12/13/2026 12:00 PM");
        let line = |text: &str| Line::from(invocation_spans(&invocation(text))).to_string();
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

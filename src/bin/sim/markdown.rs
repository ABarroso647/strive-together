use chrono::{DateTime, Utc};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::palette;

pub type Resolve<'a> = &'a dyn Fn(u64) -> Option<String>;

pub fn render(text: &str, base: Style, resolve: Resolve) -> Vec<Line<'static>> {
    text.split('\n')
        .map(|line| Line::from(inline(line, base, resolve)))
        .collect()
}

fn inline(text: &str, base: Style, resolve: Resolve) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut bold = false;
    let styled = |bold: bool| {
        if bold {
            base.add_modifier(Modifier::BOLD)
        } else {
            base
        }
    };
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with("**") && (bold || rest[2..].contains("**")) {
            flush(&mut spans, &mut plain, styled(bold));
            bold = !bold;
            i += 2;
            continue;
        }
        if let Some(code) = rest.strip_prefix('`')
            && let Some(end) = code.find('`')
        {
            flush(&mut spans, &mut plain, styled(bold));
            spans.push(Span::styled(
                code[..end].to_string(),
                base.bg(palette::CODE_BG),
            ));
            i += end + 2;
            continue;
        }
        if let Some((span, len)) = tag(rest, resolve) {
            flush(&mut spans, &mut plain, styled(bold));
            spans.push(span);
            i += len;
            continue;
        }
        if let Some((label, len)) = masked_link(rest) {
            flush(&mut spans, &mut plain, styled(bold));
            spans.extend(inline(label, styled(bold).fg(palette::LINK), resolve));
            i += len;
            continue;
        }
        let ch = rest.chars().next().expect("rest is not empty");
        plain.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut spans, &mut plain, styled(bold));
    spans
}

fn flush(spans: &mut Vec<Span<'static>>, plain: &mut String, style: Style) {
    if !plain.is_empty() {
        spans.push(Span::styled(std::mem::take(plain), style));
    }
}

fn tag(rest: &str, resolve: Resolve) -> Option<(Span<'static>, usize)> {
    if !rest.starts_with('<') {
        return None;
    }
    let inner = &rest[1..rest.find('>')?];
    let len = inner.len() + 2;
    let mention = Style::default()
        .fg(palette::MENTION_FG)
        .bg(palette::MENTION_BG);
    if let Some(id) = inner.strip_prefix('@') {
        let id = id.strip_prefix('!').unwrap_or(id).parse::<u64>().ok()?;
        let name = resolve(id).unwrap_or_else(|| "unknown-user".to_string());
        return Some((Span::styled(format!("@{name}"), mention), len));
    }
    if let Some(id) = inner.strip_prefix('#') {
        let name = resolve(id.parse().ok()?).unwrap_or_else(|| "unknown".to_string());
        return Some((Span::styled(format!("#{name}"), mention), len));
    }
    if let Some(stamp) = inner.strip_prefix("t:") {
        let (secs, style) = stamp.split_once(':').unwrap_or((stamp, "f"));
        let at = DateTime::<Utc>::from_timestamp(secs.parse().ok()?, 0)?;
        return Some((
            Span::styled(
                timestamp(at, style),
                Style::default().fg(palette::TEXT).bg(palette::CODE_BG),
            ),
            len,
        ));
    }
    None
}

fn timestamp(at: DateTime<Utc>, style: &str) -> String {
    let format = match style {
        "t" => "%-I:%M %p",
        "T" => "%-I:%M:%S %p",
        "d" => "%m/%d/%Y",
        "D" => "%B %-d, %Y",
        "F" => "%A, %B %-d, %Y %-I:%M %p",
        _ => "%B %-d, %Y %-I:%M %p",
    };
    at.format(format).to_string()
}

fn masked_link(rest: &str) -> Option<(&str, usize)> {
    let label_end = rest.strip_prefix('[')?.find("](")? + 1;
    let url_start = label_end + 2;
    let url_len = rest[url_start..].find(')')?;
    let url = &rest[url_start..url_start + url_len];
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return None;
    }
    Some((&rest[1..label_end], url_start + url_len + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(id: u64) -> Option<String> {
        match id {
            1 => Some("Adam".to_string()),
            9 => Some("gym-tracker".to_string()),
            _ => None,
        }
    }

    fn spans(text: &str) -> Vec<(String, Style)> {
        render(text, Style::default().fg(palette::TEXT), &names)
            .into_iter()
            .flat_map(|line| line.spans)
            .map(|span| (span.content.to_string(), span.style))
            .collect()
    }

    fn text_style() -> Style {
        Style::default().fg(palette::TEXT)
    }

    #[test]
    fn bold_runs_become_bold_spans() {
        assert_eq!(
            spans("**Szn 3** has ended."),
            vec![
                (
                    "Szn 3".to_string(),
                    text_style().add_modifier(Modifier::BOLD)
                ),
                (" has ended.".to_string(), text_style()),
            ]
        );
    }

    #[test]
    fn unclosed_bold_marker_stays_literal() {
        assert_eq!(spans("2 ** 3"), vec![("2 ** 3".to_string(), text_style())]);
    }

    #[test]
    fn mentions_resolve_or_fall_back_like_discord() {
        let mention = Style::default()
            .fg(palette::MENTION_FG)
            .bg(palette::MENTION_BG);
        assert_eq!(
            spans("<@1> vs <@!2> in <#9> and <#8>"),
            vec![
                ("@Adam".to_string(), mention),
                (" vs ".to_string(), text_style()),
                ("@unknown-user".to_string(), mention),
                (" in ".to_string(), text_style()),
                ("#gym-tracker".to_string(), mention),
                (" and ".to_string(), text_style()),
                ("#unknown".to_string(), mention),
            ]
        );
    }

    #[test]
    fn mention_inside_bold_keeps_bold_around_it() {
        let got = spans("🏆 **champion: <@1>**");
        assert_eq!(got[1].0, "champion: ");
        assert!(got[1].1.add_modifier.contains(Modifier::BOLD));
        assert_eq!(got[2].0, "@Adam");
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn inline_code_and_masked_links() {
        let got = spans("Use `/gym season new` or [**Szn 2**](https://discord.com/channels/1/2/3)");
        assert_eq!(
            got[1],
            (
                "/gym season new".to_string(),
                text_style().bg(palette::CODE_BG)
            )
        );
        assert_eq!(got[3].0, "Szn 2");
        assert_eq!(
            got[3].1,
            text_style().fg(palette::LINK).add_modifier(Modifier::BOLD)
        );
    }

    #[test]
    fn discord_timestamps_render_in_utc() {
        assert_eq!(spans("<t:1798372800:f>")[0].0, "December 27, 2026 12:00 PM");
        assert_eq!(spans("<t:1798372800:d>")[0].0, "12/27/2026");
        assert_eq!(spans("<t:1798372800>")[0].0, "December 27, 2026 12:00 PM");
    }

    #[test]
    fn newlines_split_lines() {
        let lines = render("a\n\nb", Style::default(), &names);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1].width(), 0);
    }
}

use chrono::{DateTime, Utc};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::palette;
use crate::tz::Zone;
use crate::wrap::wrap;

pub type Resolve<'a> = &'a dyn Fn(u64) -> Option<String>;

/// Discord's block-quote bar: a thin left bar and a gap before the quoted text.
pub const QUOTE_BAR: &str = "▎ ";

/// Renders Discord markdown: `> `/`>>> ` quotes, `-# ` subtext and `#`/`##`/`###` headers per
/// line, then `**bold**`, `*italic*`/`_italic_`, `__underline__`, `~~strike~~`, `` `code` ``,
/// links, mentions and timestamps inline.
pub fn render(
    text: &str,
    base: Style,
    resolve: Resolve,
    now: DateTime<Utc>,
    zone: Zone,
) -> Vec<Line<'static>> {
    let mut quote_rest = false;
    text.split('\n')
        .map(|line| {
            let (quoted, line) = if quote_rest {
                (true, line)
            } else if let Some(rest) = line.strip_prefix(">>> ") {
                quote_rest = true;
                (true, rest)
            } else if let Some(rest) = line.strip_prefix("> ") {
                (true, rest)
            } else if line == ">" {
                (true, "")
            } else {
                (false, line)
            };
            let (style, line) = block(line, base);
            let mut spans = inline(line, style, resolve, now, zone);
            if quoted {
                spans.insert(0, palette::span(QUOTE_BAR, palette::fg(palette::QUOTE)));
            }
            Line::from(spans)
        })
        .collect()
}

/// Line-level style: headers are bold, `-# ` subtext is muted.
fn block(line: &str, base: Style) -> (Style, &str) {
    for header in ["### ", "## ", "# "] {
        if let Some(rest) = line.strip_prefix(header) {
            return (base.add_modifier(Modifier::BOLD), rest);
        }
    }
    match line.strip_prefix("-# ") {
        Some(rest) => (base.fg(palette::MUTED), rest),
        None => (base, line),
    }
}

/// Wraps a rendered line; quoted lines keep their bar on every wrapped row.
pub fn wrap_line(line: &Line<'static>, width: usize) -> Vec<Line<'static>> {
    let Some(bar) = line.spans.first().filter(|span| span.content == QUOTE_BAR) else {
        return wrap(line, width);
    };
    let body = Line::from(line.spans[1..].to_vec()).style(line.style);
    wrap(&body, width.saturating_sub(bar.width()))
        .into_iter()
        .map(|row| {
            let mut spans = vec![bar.clone()];
            spans.extend(row.spans);
            Line::from(spans).style(row.style)
        })
        .collect()
}

/// Open inline styles; `*` and `_` italics close only with their own marker.
#[derive(Clone, Copy, Default)]
struct Marks {
    bold: bool,
    star: bool,
    under: bool,
    underline: bool,
    strike: bool,
}

impl Marks {
    fn style(self, base: Style) -> Style {
        [
            (self.bold, Modifier::BOLD),
            (self.star || self.under, Modifier::ITALIC),
            (self.underline, Modifier::UNDERLINED),
            (self.strike, Modifier::CROSSED_OUT),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(base, |style, (_, modifier)| style.add_modifier(modifier))
    }
}

fn word(ch: Option<char>) -> bool {
    ch.is_some_and(char::is_alphanumeric)
}

fn inline(
    text: &str,
    base: Style,
    resolve: Resolve,
    now: DateTime<Utc>,
    zone: Zone,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut marks = Marks::default();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let before = text[..i].chars().next_back();
        let mut toggled = None;
        for (marker, flag) in [("**", 0), ("__", 1), ("~~", 2)] {
            let open = [marks.bold, marks.underline, marks.strike][flag];
            if rest.starts_with(marker) && (open || rest[2..].contains(marker)) {
                toggled = Some((2, flag));
                break;
            }
        }
        // A single `*`/`_` here is never half of a pair: pairs were consumed above.
        let single = |m: char| rest.starts_with(m) && !rest[1..].starts_with(m);
        if toggled.is_none() && single('*') {
            let opens = rest[1..].chars().next().is_some_and(|c| !c.is_whitespace());
            if marks.star || (opens && rest[1..].contains('*')) {
                toggled = Some((1, 3));
            }
        } else if toggled.is_none() && single('_') {
            let next = rest[1..].chars().next();
            let opens = next.is_some_and(|c| !c.is_whitespace());
            // `_` italics need word boundaries, so `log_past` stays literal.
            let closes = |(at, _): (usize, &str)| !word(rest[at + 2..].chars().next());
            if (marks.under && !word(next))
                || (!marks.under
                    && !word(before)
                    && opens
                    && rest[1..].match_indices('_').any(closes))
            {
                toggled = Some((1, 4));
            }
        }
        if let Some((len, flag)) = toggled {
            flush(&mut spans, &mut plain, marks.style(base));
            let mark = match flag {
                0 => &mut marks.bold,
                1 => &mut marks.underline,
                2 => &mut marks.strike,
                3 => &mut marks.star,
                _ => &mut marks.under,
            };
            *mark = !*mark;
            i += len;
            continue;
        }
        let styled = marks.style(base);
        if let Some(code) = rest.strip_prefix('`')
            && let Some(end) = code.find('`')
        {
            flush(&mut spans, &mut plain, styled);
            spans.push(palette::span(
                code[..end].to_string(),
                base.bg(palette::CODE_BG),
            ));
            i += end + 2;
            continue;
        }
        if let Some((span, len)) = tag(rest, resolve, now, zone) {
            flush(&mut spans, &mut plain, styled);
            spans.push(span);
            i += len;
            continue;
        }
        if let Some((label, len)) = masked_link(rest) {
            flush(&mut spans, &mut plain, styled);
            spans.extend(inline(label, styled.fg(palette::LINK), resolve, now, zone));
            i += len;
            continue;
        }
        if let Some(url) = bare_link(rest) {
            flush(&mut spans, &mut plain, styled);
            spans.push(palette::span(url.to_string(), styled.fg(palette::LINK)));
            i += url.len();
            continue;
        }
        let ch = rest.chars().next().expect("rest is not empty");
        plain.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut spans, &mut plain, marks.style(base));
    spans
}

fn flush(spans: &mut Vec<Span<'static>>, plain: &mut String, style: Style) {
    if !plain.is_empty() {
        spans.push(palette::span(std::mem::take(plain), style));
    }
}

fn tag(
    rest: &str,
    resolve: Resolve,
    now: DateTime<Utc>,
    zone: Zone,
) -> Option<(Span<'static>, usize)> {
    let inner = rest.strip_prefix('<')?;
    let end = inner.find('>')?;
    let inner = &inner[..end];
    let len = inner.len() + 2;
    let mention = palette::chip(palette::MENTION_FG, palette::MENTION_BG);
    if let Some(id) = inner.strip_prefix('@') {
        let id = id.strip_prefix('!').unwrap_or(id).parse::<u64>().ok()?;
        let name = resolve(id).unwrap_or_else(|| "unknown-user".to_string());
        return Some((Span::styled(format!("@{name}"), mention), len));
    }
    if let Some(id) = inner.strip_prefix('#') {
        let name = resolve(id.parse().ok()?).unwrap_or_else(|| "unknown".to_string());
        return Some((Span::styled(format!("#{name}"), mention), len));
    }
    let stamp = inner.strip_prefix("t:")?;
    let (secs, style) = stamp.split_once(':').unwrap_or((stamp, "f"));
    let at = DateTime::<Utc>::from_timestamp(secs.parse().ok()?, 0)?;
    Some((
        Span::styled(
            timestamp(at, style, now, zone),
            palette::chip(palette::TEXT, palette::CODE_BG),
        ),
        len,
    ))
}

fn timestamp(at: DateTime<Utc>, style: &str, now: DateTime<Utc>, zone: Zone) -> String {
    if style == "R" {
        return relative(at, now);
    }
    let format = match style {
        "t" => "%-I:%M %p",
        "T" => "%-I:%M:%S %p",
        "d" => "%m/%d/%Y",
        "D" => "%B %-d, %Y",
        "F" => "%A, %B %-d, %Y %-I:%M %p",
        _ => "%B %-d, %Y %-I:%M %p",
    };
    zone.dt(at).format(format).to_string()
}

fn relative(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (at - now).num_seconds();
    let future = seconds > 0;
    let abs = seconds.unsigned_abs();
    let phrase = match abs {
        0..=44 => "a few seconds".to_string(),
        45..=89 => "a minute".to_string(),
        90..=2699 => format!("{} minutes", (abs + 30) / 60),
        2700..=5399 => "an hour".to_string(),
        5400..=79_200 => format!("{} hours", (abs + 1800) / 3600),
        79_201..=129_600 => "a day".to_string(),
        129_601..=2_246_400 => format!("{} days", (abs + 43_200) / 86_400),
        2_246_401..=3_888_000 => "a month".to_string(),
        3_888_001..=27_648_000 => format!("{} months", (abs + 1_296_000) / 2_592_000),
        27_648_001..=47_347_200 => "a year".to_string(),
        _ => format!("{} years", ((abs + 15_768_000) / 31_536_000).max(2)),
    };
    if future {
        format!("in {phrase}")
    } else {
        format!("{phrase} ago")
    }
}

fn bare_link(rest: &str) -> Option<&str> {
    if !(rest.starts_with("http://") || rest.starts_with("https://")) {
        return None;
    }
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches(['.', ',', ')', ']', '>']);
    (url.len() > 7).then_some(url)
}

fn masked_link(rest: &str) -> Option<(&str, usize)> {
    let label_end = rest.strip_prefix('[')?.find("](")? + 1;
    let url_start = label_end + 2;
    let url_len = rest[url_start..].find(')')?;
    let url = &rest[url_start..url_start + url_len];
    (url.starts_with("http://") || url.starts_with("https://"))
        .then_some((&rest[1..label_end], url_start + url_len + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap()
    }

    fn names(id: u64) -> Option<String> {
        (id == 1)
            .then(|| "Adam".into())
            .or((id == 9).then(|| "gym-tracker".into()))
    }

    fn spans(text: &str) -> Vec<(String, Style)> {
        render(text, palette::fg(palette::TEXT), &names, now(), Zone::Utc)
            .into_iter()
            .flat_map(|line| line.spans)
            .map(|span| (span.content.to_string(), span.style))
            .collect()
    }

    #[test]
    fn inline_markup_mentions_and_timestamps() {
        let base = palette::fg(palette::TEXT);
        assert_eq!(
            spans("**Szn 3** ok")[0],
            ("Szn 3".into(), base.add_modifier(Modifier::BOLD))
        );
        assert_eq!(
            spans("[**Szn 2**](https://x.y)")[0],
            (
                "Szn 2".into(),
                base.fg(palette::LINK).add_modifier(Modifier::BOLD)
            )
        );
        assert_eq!(render("a\n\nb", base, &names, now(), Zone::Utc).len(), 3);
        assert_eq!(spans("2 ** 3")[0], ("2 ** 3".into(), base));
        assert_eq!(spans("Use `/gym season new` now")[1].0, "/gym season new");
        assert_eq!(
            spans("[x](ftp://example.com)")[0].0,
            "[x](ftp://example.com)"
        );
        let mention = palette::chip(palette::MENTION_FG, palette::MENTION_BG);
        let got = spans("<@1> <@!2> <#9> <#8>");
        for (i, want) in ["@Adam", "@unknown-user", "#gym-tracker", "#unknown"]
            .iter()
            .enumerate()
        {
            assert_eq!(got[i * 2], ((*want).into(), mention));
        }
        assert_eq!(spans("<t:1798372800:f>")[0].0, "December 27, 2026 12:00 PM");
        let zone = Zone::parse("-05:00").unwrap();
        let at = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();
        let line = render(
            &format!("<t:{}:f>", at.timestamp()),
            base,
            &names,
            now(),
            zone,
        );
        assert_eq!(line[0].to_string(), "December 20, 2026 7:05 AM");
        let relative = |offset: i64| {
            let at = now() + chrono::Duration::seconds(offset);
            spans(&format!("<t:{}:R>", at.timestamp()))[0].0.clone()
        };
        assert_eq!(relative(30), "in a few seconds");
        assert_eq!(relative(300), "in 5 minutes");
        assert_eq!(relative(3600), "in an hour");
        assert_eq!(relative(-60), "a minute ago");
        assert_eq!(relative(-2 * 86_400), "2 days ago");
        assert_eq!(relative(-70 * 86_400), "2 months ago");
        assert_eq!(relative(365 * 86_400), "in a year");
        let link = spans("Vote posted: https://discord.com/channels/1/2/3");
        assert_eq!(link[0].0, "Vote posted: ");
        assert_eq!(link[1].0, "https://discord.com/channels/1/2/3");
        assert_eq!(link[1].1, base.fg(palette::LINK));
        assert_eq!(spans("see (https://example.com/a).")[0].0, "see (");
        assert_eq!(
            spans("see (https://example.com/a).")[1].0,
            "https://example.com/a"
        );
        assert_eq!(spans("see (https://example.com/a).")[2].0, ").");
        assert_eq!(spans("🪪 Everyone")[0].0, "🪪 Everyone");
        assert_eq!(spans("🪦 Last")[0].0, "🪦 Last");
    }

    #[test]
    fn discord_styles_italic_underline_strike_quote_subtext_headers() {
        let base = palette::fg(palette::TEXT);
        let with = |modifier: Modifier| base.add_modifier(modifier);
        let quote = palette::fg(palette::QUOTE);
        let cases: Vec<(&str, Vec<(&str, Style)>)> = vec![
            (
                "week 2 _(only with 2 weeks)_",
                vec![
                    ("week 2 ", base),
                    ("(only with 2 weeks)", with(Modifier::ITALIC)),
                ],
            ),
            (
                "to now *(current)*",
                vec![("to now ", base), ("(current)", with(Modifier::ITALIC))],
            ),
            (
                "log_past and snake_case_name",
                vec![("log_past and snake_case_name", base)],
            ),
            (
                "my_var and _x_",
                vec![("my_var and ", base), ("x", with(Modifier::ITALIC))],
            ),
            ("2 * 3 * 4", vec![("2 * 3 * 4", base)]),
            (
                "__under__ x",
                vec![("under", with(Modifier::UNDERLINED)), (" x", base)],
            ),
            ("~~gone~~", vec![("gone", with(Modifier::CROSSED_OUT))]),
            (
                "**_both_**",
                vec![("both", with(Modifier::BOLD).add_modifier(Modifier::ITALIC))],
            ),
            (
                "***both***",
                vec![("both", with(Modifier::BOLD).add_modifier(Modifier::ITALIC))],
            ),
            (
                "___both___",
                vec![(
                    "both",
                    with(Modifier::UNDERLINED).add_modifier(Modifier::ITALIC),
                )],
            ),
            ("2 * 3 and a*b", vec![("2 * 3 and a*b", base)]),
            ("`a_b_c`", vec![("a_b_c", base.bg(palette::CODE_BG))]),
            (
                "> quoted **bold**",
                vec![
                    (QUOTE_BAR, quote),
                    ("quoted ", base),
                    ("bold", with(Modifier::BOLD)),
                ],
            ),
            (
                "-# small print",
                vec![("small print", base.fg(palette::MUTED))],
            ),
            ("# Big", vec![("Big", with(Modifier::BOLD))]),
            ("## Mid", vec![("Mid", with(Modifier::BOLD))]),
            ("### Small", vec![("Small", with(Modifier::BOLD))]),
            ("#gym and -#x", vec![("#gym and -#x", base)]),
        ];
        for (text, want) in cases {
            let got = spans(text);
            let got: Vec<(&str, Style)> = got.iter().map(|(s, st)| (s.as_str(), *st)).collect();
            assert_eq!(got, want, "{text}");
        }
        let lines = render(">>> one\ntwo", base, &names, now(), Zone::Utc);
        assert!(lines.iter().all(|line| line.spans[0].content == QUOTE_BAR));
        let plain = render("> x\nnot quoted", base, &names, now(), Zone::Utc);
        assert_ne!(plain[1].spans[0].content, QUOTE_BAR);
        let long = &render(
            &format!("> {}", "word ".repeat(12)),
            base,
            &names,
            now(),
            Zone::Utc,
        )[0];
        let rows = wrap_line(long, 20);
        assert!(rows.len() > 2);
        for row in &rows {
            assert_eq!(row.spans[0].content, QUOTE_BAR, "bar on every wrapped row");
            assert!(row.width() <= 20);
        }
    }
}

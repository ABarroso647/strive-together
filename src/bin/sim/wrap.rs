use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

struct Segment {
    pieces: Vec<(String, Style)>,
    width: usize,
    space: bool,
}

struct Wrapped {
    lines: Vec<Line<'static>>,
    current: Vec<(String, Style)>,
    used: usize,
    width: usize,
    style: Style,
}

pub fn wrap(line: &Line<'static>, width: usize) -> Vec<Line<'static>> {
    let mut out = Wrapped {
        lines: Vec::new(),
        current: Vec::new(),
        used: 0,
        width: width.max(1),
        style: line.style,
    };
    let mut pending_space: Option<Segment> = None;
    let mut leading = true;
    for segment in segments(line) {
        if segment.space {
            if leading {
                out.push_segment(&segment);
            } else {
                pending_space = Some(segment);
            }
            continue;
        }
        leading = false;
        let space = pending_space.take();
        let space_width = space.as_ref().map_or(0, |s| s.width);
        if out.used > 0 && out.used + space_width + segment.width > out.width {
            out.break_line();
        } else if let Some(space) = space
            && out.used > 0
        {
            out.push_segment(&space);
        }
        out.push_segment(&segment);
    }
    out.break_line();
    out.lines
}

impl Wrapped {
    fn push_segment(&mut self, segment: &Segment) {
        for (text, style) in &segment.pieces {
            for ch in text.chars() {
                let w = ch.width().unwrap_or(0);
                if self.used > 0 && self.used + w > self.width {
                    self.break_line();
                }
                match self.current.last_mut() {
                    Some((last, last_style)) if last_style == style => last.push(ch),
                    _ => self.current.push((ch.to_string(), *style)),
                }
                self.used += w;
            }
        }
    }

    fn break_line(&mut self) {
        let spans: Vec<_> = self
            .current
            .drain(..)
            .map(|(t, s)| Span::styled(t, s))
            .collect();
        self.lines.push(Line::from(spans).style(self.style));
        self.used = 0;
    }
}

fn segments(line: &Line<'static>) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    for span in &line.spans {
        for ch in span.content.chars() {
            let space = ch == ' ';
            let w = ch.width().unwrap_or(0);
            if let Some(segment) = segments.last_mut().filter(|s| s.space == space) {
                segment.width += w;
                match segment.pieces.last_mut() {
                    Some((text, style)) if *style == span.style => text.push(ch),
                    _ => segment.pieces.push((ch.to_string(), span.style)),
                }
            } else {
                segments.push(Segment {
                    pieces: vec![(ch.to_string(), span.style)],
                    width: w,
                    space,
                });
            }
        }
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    fn wrapped(line: &Line<'static>, width: usize) -> Vec<String> {
        wrap(line, width).iter().map(Line::to_string).collect()
    }

    #[test]
    fn wraps_words_styles_hard_breaks_and_wide_emoji() {
        let joined = |text: &str, width| wrapped(&Line::from(text.to_string()), width).join("|");
        assert_eq!(
            joined("Here's the wrapped recap for everyone", 16),
            "Here's the|wrapped recap|for everyone"
        );
        assert_eq!(joined("abcdefghij xy", 4), "abcd|efgh|ij|xy");
        assert_eq!(joined("🔥🔥🔥 hype", 6), "🔥🔥🔥|hype");
        assert_eq!(joined("🔥🔥🔥 hype", 5), "🔥🔥|🔥|hype");
        assert_eq!(joined("  • a b", 20), "  • a b");
        assert_eq!(joined("", 20), "");
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let spans = vec![Span::raw("ends "), Span::styled("Szn 3 Wrapped", bold)];
        let lines = wrap(&Line::from(spans), 9);
        let strings: Vec<_> = lines.iter().map(Line::to_string).collect();
        assert_eq!(strings, ["ends Szn", "3 Wrapped"]);
        assert_eq!(
            (lines[0].spans[1].style, lines[1].spans[0].style),
            (bold, bold)
        );
    }
}

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Datelike;
use image::codecs::gif::{GifEncoder, Repeat as GifRepeat};
use image::{Delay, Frame};
use std::fmt::Write;

use super::stats::{GoalOutcome, Hyped, MEMBER_COLORS, Member, RaceRow, RaceWeek, Wrapped};
use crate::Error;
use crate::core::People;
use crate::images::gym::summary::capitalize_first as cap;
use crate::images::{escape_svg, render_svg_to_png};
use crate::util::rng::Mulberry32;
use crate::util::time::short_date as fmt_date;

const FONT: &str = "DejaVu Sans";
const BG: &str = "#2f3136";
const CARD: &str = "#36393f";
const DARK: &str = "#202225";
const LINE: &str = "#40444b";
const WHITE: &str = "#ffffff";
const TEXT: &str = "#dcddde";
const MUTED: &str = "#b9bbbe";
const DIM: &str = "#72767d";
const GREEN: &str = "#43b581";
const RED: &str = "#f04747";
const BLUE: &str = "#5b8fbd";
const AMBER: &str = "#faa61a";
const GOLD: &str = "#f5c542";
const SILVER: &str = "#c0c6cf";
const BRONZE: &str = "#cd7f32";
const FIRE: &str = "#ff7a1a";
const INK: &str = "#2b2d31";
const CONFETTI: [&str; 5] = ["#f5c542", "#43b581", "#5865f2", "#eb459e", "#faa61a"];
const PALETTE: [&str; 7] = [
    "#5865f2", "#eb459e", "#3ba55d", "#faa61a", "#1abc9c", "#ed4245", "#9b59b6",
];
const CONSISTENCY_NOTE: &str =
    "Share of weekly goals hit (LOA weeks don't count against you) · longest run of goals in a row";
const RANK_NOTE: &str = "rank: goals, fewest LOA, workouts, name";
const STANDINGS_NOTE: &str =
    "Ranked by goals met, then fewest LOA weeks, then most workouts, then name.";

/// Tween frames rendered per week in the race GIF.
pub const RACE_TWEEN_FRAMES: usize = 6;
/// Confetti frames played after the last week of the race GIF.
pub const RACE_CONFETTI_FRAMES: usize = 16;
const RACE_FRAME_CS: u16 = 7;
const RACE_WEEK_HOLD: u16 = 3;
const RACE_FINAL_HOLD: u16 = 40;
const PODIUM_FRAMES: usize = 30;
const PODIUM_FRAME_CS: u16 = 7;
const PODIUM_FINAL_HOLD: u16 = 30;
/// Discord rejects attachments over this size.
pub const MAX_GIF_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Weight {
    Normal,
    Bold,
}

#[derive(Clone, Copy)]
struct Style {
    size: f64,
    weight: Weight,
    fill: &'static str,
    anchor: &'static str,
}

/// Text styles: `t` normal, `b` bold, `m` middle, `bm` bold middle, `e` end, `be` bold end.
macro_rules! styles {
    ($($name:ident($weight:ident, $anchor:expr)),* $(,)?) => {
        $(const fn $name(size: f64, fill: &'static str) -> Style {
            Style { size, weight: Weight::$weight, fill, anchor: $anchor }
        })*
    };
}
styles! {
    t(Normal, "start"), b(Bold, "start"), mid(Normal, "middle"),
    bm(Bold, "middle"), e(Normal, "end"), be(Bold, "end"),
}

/// Small SVG builder shared by every wrapped image.
struct Svg(String);

impl Svg {
    fn viewport(w: u32, h: u32, base_w: u32, base_h: u32) -> Self {
        Self(format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{w}" height="{h}" viewBox="0 0 {base_w} {base_h}"><rect width="{base_w}" height="{base_h}" fill="{BG}"/>"#
        ))
    }
    fn open(w: u32, h: u32) -> Self {
        Self::viewport(w, h, w, h)
    }
    fn scaled(base_w: u32, base_h: u32, w: u32, h: u32) -> Self {
        Self::viewport(w, h, base_w, base_h)
    }
    fn raw(&mut self, svg: impl AsRef<str>) {
        self.0.push_str(svg.as_ref());
    }
    fn text(&mut self, x: f64, y: f64, text: impl AsRef<str>, st: Style) {
        let body = escape_svg(text.as_ref());
        let Style {
            size,
            weight,
            fill,
            anchor,
        } = st;
        let weight = match weight {
            Weight::Normal => "normal",
            Weight::Bold => "bold",
        };
        write!(self.0, r#"<text x="{x}" y="{y}" font-family="{FONT}" font-size="{size}" font-weight="{weight}" fill="{fill}" text-anchor="{anchor}">{body}</text>"#).unwrap();
    }
    fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, rx: f64, fill: &str) {
        write!(self.0, r#"<rect x="{x:.1}" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="{rx:.1}" fill="{fill}"/>"#).unwrap();
    }
    fn circle(&mut self, cx: f64, cy: f64, r: f64, fill: &str) {
        self.raw(format!(
            r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="{r:.1}" fill="{fill}"/>"#
        ));
    }
    fn ring(&mut self, cx: f64, cy: f64, r: f64, stroke: &str, width: f64, fill: &str) {
        write!(self.0, r#"<circle cx="{cx:.1}" cy="{cy:.1}" r="{r:.1}" fill="{fill}" stroke="{stroke}" stroke-width="{width:.1}"/>"#).unwrap();
    }
    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, stroke: &str) {
        self.raw(format!(
            r#"<line x1="{x1:.1}" y1="{y1:.1}" x2="{x2:.1}" y2="{y2:.1}" stroke="{stroke}"/>"#
        ));
    }
    fn finish(mut self, w: u32, h: u32) -> Result<Vec<u8>, Error> {
        self.0.push_str("</svg>");
        render_svg_to_png(&self.0, w, h)
    }
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}
/// Shrinks a label's font size until its estimated width fits `width`.
fn fit_font(text: &str, width: f64, max: f64, min: f64) -> f64 {
    (width / (text.chars().count().max(1) as f64 * 0.58)).clamp(min, max)
}
fn text_width(text: &str, size: f64) -> f64 {
    text.chars().count() as f64 * size * 0.58
}
pub(super) fn pct(x: f64) -> String {
    format!("{}%", js_round(x * 100.0))
}
fn rate_color(r: f64) -> &'static str {
    if r >= 0.75 {
        GREEN
    } else if r >= 0.5 {
        AMBER
    } else {
        RED
    }
}
fn place_color(place: usize) -> &'static str {
    match place {
        1 => GOLD,
        2 => SILVER,
        _ => BRONZE,
    }
}
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}
fn loa_note(m: &Member) -> String {
    if m.loa_weeks > 0 {
        format!(" · {} LOA", m.loa_weeks)
    } else {
        String::new()
    }
}

fn image_format(bytes: &[u8]) -> Option<image::ImageFormat> {
    use image::ImageFormat::{Gif, Jpeg, Png, WebP};
    let format = image::guess_format(bytes).ok()?;
    matches!(format, Png | Jpeg | Gif | WebP).then_some(format)
}

pub(super) fn data_uri(bytes: &[u8]) -> Option<String> {
    let format = image_format(bytes)?;
    image::load_from_memory_with_format(bytes, format).ok()?;
    Some(format!(
        "data:{};base64,{}",
        format.to_mime_type(),
        BASE64.encode(bytes)
    ))
}

struct Face<'a> {
    name: &'a str,
    color: &'static str,
    avatar: Option<String>,
}

impl<'a> Face<'a> {
    fn of(m: &'a Member, people: &People) -> Self {
        Face {
            name: &m.name,
            color: m.color,
            avatar: people.avatar_png(m.user_id).and_then(data_uri),
        }
    }
}

fn avatar(cx: f64, cy: f64, r: f64, face: &Face, clip_id: &str) -> String {
    if let Some(uri) = &face.avatar {
        let (x, y, d) = (cx - r, cy - r, r * 2.0);
        return format!(
            r#"<clipPath id="{clip_id}"><circle cx="{cx}" cy="{cy}" r="{r}"/></clipPath><image x="{x}" y="{y}" width="{d}" height="{d}" preserveAspectRatio="xMidYMid slice" clip-path="url(#{clip_id})" xlink:href="{uri}"/>"#
        );
    }
    let initial: String = face
        .name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_string(), |c| c.to_uppercase().collect());
    let mut svg = Svg(String::new());
    svg.circle(cx, cy, r, face.color);
    svg.text(cx, cy + r * 0.38, initial, bm(js_round(r * 1.05), WHITE));
    svg.0
}

fn medal(cx: f64, cy: f64, r: f64, place: usize) -> String {
    let mut svg = Svg(String::new());
    let (ring, fill) = (r - 3.0, place_color(place));
    svg.raw(format!(r##"<circle cx="{cx}" cy="{cy}" r="{r}" fill="{fill}"/><circle cx="{cx}" cy="{cy}" r="{ring}" fill="none" stroke="#000" stroke-opacity="0.2" stroke-width="2"/>"##));
    let (num, style) = (place.to_string(), bm(js_round(r * 1.15), INK));
    svg.text(cx, cy + r * 0.42, num, style);
    svg.0
}

fn crown(x: f64, y: f64, s: f64, fill: &str) -> String {
    let pts = [
        (0.04, 0.72),
        (0.0, 0.24),
        (0.27, 0.48),
        (0.5, 0.06),
        (0.73, 0.48),
        (1.0, 0.24),
        (0.96, 0.72),
    ];
    let d = pts
        .iter()
        .map(|&(fx, fy)| format!("{:.1} {:.1}", x + s * fx, y + s * fy))
        .collect::<Vec<_>>()
        .join(" L ");
    let mut svg = Svg(String::new());
    let (rx, ry, rw, rh, rr) = (x + s * 0.04, y + s * 0.7, s * 0.92, s * 0.22, s * 0.07);
    svg.raw(format!(r#"<path d="M{d} Z" fill="{fill}"/><rect x="{rx:.1}" y="{ry:.1}" width="{rw:.1}" height="{rh:.1}" rx="{rr:.1}" fill="{fill}"/>"#));
    for (fx, fy, r) in [(0.0, 0.24, 0.09), (0.5, 0.06, 0.1), (1.0, 0.24, 0.09)] {
        svg.circle(x + s * fx, y + s * fy, s * r, fill);
    }
    svg.0
}

fn flame(x: f64, y: f64, k: f64, fill: &str) -> String {
    format!(
        r#"<path transform="translate({x} {y}) scale({k})" d="M10 0 C14 8 22 12 20 24 C19 32 13 36 10 36 C4 36 0 30 0 24 C0 16 6 14 6 6 C9 10 10 12 10 0 Z" fill="{fill}"/><path transform="translate({x} {y}) scale({k})" d="M10 16 C13 21 15 24 14 29 C13 33 11 34 10 34 C7 34 5 31 5 28 C5 24 8 22 10 16 Z" fill="{GOLD}"/>"#
    )
}

fn render_png(w: u32, h: u32, draw: impl FnOnce(&mut Svg)) -> Result<Vec<u8>, Error> {
    let mut s = Svg::open(w, h);
    draw(&mut s);
    s.finish(w, h)
}

fn date_range(w: &Wrapped) -> String {
    let (start, end) = (w.weeks[0].start, w.weeks[w.weeks.len() - 1].end);
    if start.year() == end.year() {
        format!("{} – {}, {}", fmt_date(&start), fmt_date(&end), end.year())
    } else {
        let (a, b) = (fmt_date(&start), fmt_date(&end));
        format!("{a}, {} – {b}, {}", start.year(), end.year())
    }
}

pub fn headline_png(w: &Wrapped) -> Result<Vec<u8>, Error> {
    render_png(600, 330, |s| {
        let title = format!("{} Wrapped", w.season_name);
        s.text(18.0, 40.0, title, b(26.0, WHITE));
        let range = date_range(w);
        let weeks = plural(w.weeks.len(), "week", "weeks");
        let people = plural(w.members.len(), "person", "people");
        let subtitle = format!("{range} · {weeks} · {people}");
        s.text(18.0, 62.0, subtitle, t(13.0, MUTED));
        let h = &w.headline;
        let top = h.type_totals.first();
        let top_type = top.map_or("—".into(), |(name, _)| cap(name));
        let top_count = top.map_or(0, |(_, count)| *count);
        let rate = h.group_rate();
        let mut tile = |i: usize, value: String, text: String, color| {
            let (x, y) = (18.0 + (i % 3) as f64 * 192.0, 82.0 + (i / 3) as f64 * 92.0);
            s.rect(x, y, 180.0, 80.0, 8.0, CARD);
            s.text(x + 14.0, y + 40.0, value, b(26.0, color));
            s.text(x + 14.0, y + 62.0, text, t(12.0, MUTED));
        };
        tile(0, h.total.to_string(), "workouts logged".into(), WHITE);
        tile(1, pct(rate), "of weekly goals hit".into(), rate_color(rate));
        let top_note = format!("most popular · {} sessions", top_count);
        tile(2, top_type, top_note, WHITE);
        let busiest_week = format!("Week {}", h.busiest);
        let busiest_note = format!("busiest · {} workouts", h.busiest_count);
        tile(3, busiest_week, busiest_note, WHITE);
        tile(4, h.fires.to_string(), "fire reactions given".into(), FIRE);
        tile(5, h.photos.to_string(), "photos posted".into(), WHITE);
        s.text(18.0, 286.0, "Workout mix", b(12.0, MUTED));
        let mut x = 18.0;
        for (i, (name, count)) in h.type_totals.iter().enumerate() {
            let tw = *count as f64 / h.total.max(1) as f64 * 564.0;
            let fill = PALETTE[i % PALETTE.len()];
            s.rect(x, 296.0, tw, 18.0, 0.0, fill);
            if tw > 44.0 {
                s.text(x + tw / 2.0, 309.0, cap(name), bm(10.0, WHITE));
            }
            x += tw;
        }
    })
}

pub fn hyped_png(
    w: &Wrapped,
    hyped: &Hyped,
    people: &People,
    photo: Option<&[u8]>,
) -> Result<Vec<u8>, Error> {
    render_png(600, 320, |s| {
        s.raw(r##"<defs><clipPath id="ph"><rect x="330" y="20" width="250" height="280" rx="10"/></clipPath><linearGradient id="pg" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#4a4f5a"/><stop offset="1" stop-color="#23262b"/></linearGradient></defs>"##);
        match photo.and_then(data_uri) {
        Some(uri) => s.raw(format!(r#"<image x="330" y="20" width="250" height="280" preserveAspectRatio="xMidYMid slice" clip-path="url(#ph)" xlink:href="{uri}"/>"#)),
        None => {
            s.raw(r##"<g clip-path="url(#ph)"><rect x="330" y="20" width="250" height="280" fill="url(#pg)"/><rect x="395" y="152" width="120" height="10" rx="3" fill="#9aa0aa"/><rect x="385" y="132" width="16" height="50" rx="4" fill="#c7ccd4"/><rect x="509" y="132" width="16" height="50" rx="4" fill="#c7ccd4"/></g>"##);
            s.text(455.0, 210.0, "workout photo", mid(12.0, "#9aa0aa"));
        }
    }
        let member = w.member(hyped.user_id);
        let name = member.map_or_else(|| people.name(hyped.user_id), |m| m.name.clone());
        let face = Face {
            name: &name,
            color: member.map_or(MEMBER_COLORS[0], |m| m.color),
            avatar: people.avatar_png(hyped.user_id).and_then(data_uri),
        };
        s.text(24.0, 46.0, "Most hyped workout", b(20.0, WHITE));
        s.raw(avatar(50.0, 102.0, 26.0, &face, "av"));
        s.text(88.0, 98.0, &name, b(18.0, WHITE));
        let when = w.week_index(hyped.period_id).map_or_else(String::new, |i| {
            format!("week {} ({})", i + 1, fmt_date(&w.weeks[i].start))
        });
        let detail = format!("{} · {when}", cap(&hyped.activity_type));
        s.text(88.0, 118.0, detail, t(13.0, MUTED));
        s.raw(flame(24.0, 160.0, 2.2, FIRE));
        s.text(84.0, 232.0, hyped.fires.to_string(), b(64.0, FIRE));
        let caption = "fire reactions, the most of any";
        s.text(26.0, 270.0, caption, t(13.0, MUTED));
        let post_in = format!("post in {}", w.season_name);
        s.text(26.0, 288.0, post_in, t(13.0, MUTED));
    })
}

pub fn consistency_png(w: &Wrapped, people: &People) -> Result<Vec<u8>, Error> {
    let (row_h, top) = (44.0, 78.0);
    let h = (top + w.consistent.len() as f64 * row_h + 14.0) as u32;
    render_png(600, h, |s| {
        s.text(18.0, 34.0, "Most consistent", b(20.0, WHITE));
        s.text(18.0, 56.0, CONSISTENCY_NOTE, t(11.0, MUTED));
        for (i, &mi) in w.consistent.iter().enumerate() {
            let (m, y) = (&w.members[mi], top + i as f64 * row_h);
            if i == 0 {
                let hh = row_h - 4.0;
                s.raw(format!(r##"<rect x="10" y="{y}" width="580" height="{hh}" rx="8" fill="#3a3524" stroke="{GOLD}" stroke-width="1.5"/>"##));
            }
            let (face, clip) = (Face::of(m, people), format!("av{i}"));
            s.raw(avatar(34.0, y + 20.0, 14.0, &face, &clip));
            let size = fit_font(&m.name, 100.0, 14.0, 9.0);
            s.text(56.0, y + 25.0, &m.name, b(size, WHITE));
            let (bx, bw, rate) = (160.0, 250.0, m.rate());
            s.rect(bx, y + 12.0, bw, 16.0, 8.0, DARK);
            let (width, fill) = ((rate * bw).max(8.0), rate_color(rate));
            s.rect(bx, y + 12.0, width, 16.0, 8.0, fill);
            s.text(bx + bw + 12.0, y + 25.0, pct(rate), b(14.0, fill));
            let record = format!("{}/{}", m.met, m.met + m.missed);
            s.text(bx + bw + 56.0, y + 25.0, record, t(12.0, MUTED));
            s.rect(508.0, y + 9.0, 72.0, 22.0, 11.0, DARK);
            let streak = format!("{} in a row", m.streak);
            s.text(544.0, y + 24.0, streak, bm(11.0, TEXT));
        }
    })
}

pub fn cards_png(w: &Wrapped, people: &People) -> Result<Vec<u8>, Error> {
    let (cw, ch, gap, top, cols) = (302.0, 176.0, 12.0, 58.0, 2usize);
    let rows = w.members.len().div_ceil(cols);
    let h = (top + rows as f64 * (ch + gap) + 6.0) as u32;
    render_png(640, h, |s| {
        s.text(14.0, 34.0, "Everyone's season", b(20.0, WHITE));
        let max_count = w
            .members
            .iter()
            .flat_map(|m| m.weeks.iter().flatten().map(|wk| wk.count))
            .max()
            .unwrap_or(0)
            .max(1) as f64;
        for (i, m) in w.ranked().enumerate() {
            let x = 12.0 + (i % cols) as f64 * (cw + gap);
            let y = top + (i / cols) as f64 * (ch + gap);
            s.rect(x, y, cw, ch, 8.0, CARD);
            let face = Face::of(m, people);
            s.raw(avatar(x + 30.0, y + 30.0, 18.0, &face, &format!("av{i}")));
            s.text(x + 56.0, y + 28.0, &m.name, b(15.0, WHITE));
            let stats = format!("{} goals met · {}{}", m.met, pct(m.rate()), loa_note(m));
            s.text(x + 56.0, y + 45.0, stats, t(11.0, MUTED));
            if m.place <= 3 {
                s.raw(medal(x + cw - 24.0, y + 28.0, 14.0, m.place));
            } else {
                let place = format!("#{}", m.place);
                let px = x + cw - 14.0;
                s.text(px, y + 33.0, place, be(15.0, DIM));
            }
            let (bx, by, bh) = (x + 14.0, y + 62.0, 56.0);
            let slot = (cw - 28.0) / m.weeks.len() as f64;
            for (k, week) in m.weeks.iter().enumerate() {
                let Some(week) = week else { continue };
                let bar_h = (week.count as f64 / max_count * bh).max(3.0);
                let color = match week.outcome {
                    GoalOutcome::Loa => BLUE,
                    GoalOutcome::Met => GREEN,
                    GoalOutcome::Missed => RED,
                };
                let (rx, ry) = (bx + k as f64 * slot + 1.0, by + bh - bar_h);
                s.rect(rx, ry, slot - 2.0, bar_h, 2.0, color);
            }
            let end = x + cw - 14.0;
            s.line(bx, by + bh + 1.0, end, by + bh + 1.0, LINE);
            let best = format!("Best week: {} (W{})", m.best, m.best_week);
            let top_type = format!("Top: {}", cap(m.top_type().unwrap_or("—")));
            let streak = format!("Longest streak: {}", m.streak);
            s.text(x + 14.0, y + 142.0, best, t(11.0, TEXT));
            s.text(end, y + 142.0, top_type, e(11.0, TEXT));
            s.text(x + 14.0, y + 162.0, streak, t(11.0, TEXT));
            let led = if m.weeks_led > 0 {
                format!("Led {}", plural(m.weeks_led, "week", "weeks"))
            } else {
                format!("{} workouts", m.total)
            };
            let color = if m.weeks_led > 0 { GOLD } else { TEXT };
            s.text(end, y + 162.0, led, e(11.0, color));
        }
    })
}

pub fn last_place_png(w: &Wrapped, people: &People) -> Result<Vec<u8>, Error> {
    render_png(600, 200, |s| {
        let m = w.last_place();
        s.raw(format!(r##"<rect x="10" y="10" width="580" height="180" rx="10" fill="#2e1a1a" stroke="{RED}" stroke-width="1.5"/>"##));
        s.text(30.0, 46.0, "LAST PLACE", b(13.0, RED));
        s.raw(avatar(72.0, 112.0, 38.0, &Face::of(m, people), "av"));
        s.text(128.0, 104.0, &m.name, b(30.0, WHITE));
        let (place, of, met, rate, total) =
            (m.place, w.members.len(), m.met, pct(m.rate()), m.total);
        let line = format!("#{place} of {of} · {met} goals met · {rate} · {total} workouts");
        s.text(128.0, 130.0, line, t(13.0, MUTED));
        let goodbye = format!("{} is over. The comeback starts now.", w.season_name);
        s.text(128.0, 164.0, goodbye, t(13.0, TEXT));
    })
}

/// Deterministic burst of confetti rectangles expanding from a point and falling.
fn confetti_burst(
    size: (f64, f64),
    origin: (f64, f64),
    progress: f64,
    count: usize,
    seed: u32,
) -> String {
    let ((w, h), (orig_x, orig_y)) = (size, origin);
    let p = progress.clamp(0.0, 1.0);
    let mut rng = Mulberry32::new(seed);
    let mut out = String::new();
    for i in 0..count {
        let angle = rng.next_f64() * std::f64::consts::TAU;
        let speed = 80.0 + rng.next_f64() * 260.0;
        let (vx, vy) = (angle.cos() * speed, angle.sin() * speed - 140.0);
        let spin = (rng.next_f64() - 0.5) * 720.0;
        let rect_w = 5.0 + rng.next_f64() * 4.0;
        let rect_h = 8.0 + rng.next_f64() * 6.0;
        let x = orig_x + vx * p + (rng.next_f64() - 0.5) * 60.0 * p * p;
        let y = orig_y + vy * p + 520.0 * p * p;
        if x < -20.0 || x > w + 20.0 || y < -20.0 || y > h + 20.0 {
            continue;
        }
        let opacity = (1.0 - (p - 0.78).max(0.0) * 4.0).clamp(0.15, 1.0);
        let (fill, rx, ry, rot) = (
            CONFETTI[i % CONFETTI.len()],
            x - rect_w / 2.0,
            y - rect_h / 2.0,
            spin * p,
        );
        out += &format!(
            r#"<rect x="{rx:.1}" y="{ry:.1}" width="{rect_w:.1}" height="{rect_h:.1}" rx="1.5" fill="{fill}" opacity="{opacity:.2}" transform="rotate({rot:.1} {x:.1} {y:.1})"/>"#
        );
    }
    out
}

fn podium_frame_svg(w: &Wrapped, people: &People, progress: f64, out_w: u32, out_h: u32) -> String {
    const W: f64 = 600.0;
    const H: f64 = 380.0;
    let mut s = Svg::scaled(600, 380, out_w, out_h);
    let ranked: Vec<&Member> = w.ranked().collect();
    let intro = (progress / 0.25).clamp(0.0, 1.0);
    s.raw(format!(r#"<g opacity="{intro:.2}">"#));
    let a = W / 2.0;
    let title = format!("{} Champion", w.season_name);
    s.text(a, 40.0, title, bm(15.0, GOLD));
    let champ = &ranked[0].name;
    let champ_size = fit_font(champ, 540.0, 34.0, 16.0);
    s.text(a, 76.0, champ, bm(champ_size, WHITE));
    s.raw("</g>");
    let base = H - 18.0;
    for (place, x, height, delay) in [
        (2, a - 190.0, 110.0, 0.10),
        (1, a - 60.0, 150.0, 0.0),
        (3, a + 70.0, 80.0, 0.20),
    ] {
        let Some(m) = ranked.get(place - 1) else {
            continue;
        };
        let local = ((progress - delay) / 0.32).clamp(0.0, 1.0);
        if local <= 0.0 {
            continue;
        }
        let (ease, bw) = (1.0 - (1.0 - local).powi(3), 120.0);
        let (cx, top) = (x + bw / 2.0, base - height);
        let opacity = (local * 1.5).min(1.0);
        let scale = 0.72 + 0.28 * ease;
        let (tx, ty) = (-cx, -base);
        s.raw(format!(r#"<g opacity="{opacity:.2}" transform="translate({cx:.1} {base:.1}) scale({scale:.3}) translate({tx:.1} {ty:.1})">"#));
        s.rect(x, top, bw, height, 6.0, place_color(place));
        s.text(cx, top + 50.0, place.to_string(), bm(42.0, INK));
        let (face, clip) = (Face::of(m, people), format!("av{place}"));
        s.raw(avatar(cx, top - 64.0, 26.0, &face, &clip));
        if place == 1 {
            s.raw(crown(cx - 14.0, top - 112.0, 28.0, GOLD));
        }
        let name_size = fit_font(&m.name, 112.0, 15.0, 9.0);
        s.text(cx, top - 24.0, &m.name, bm(name_size, WHITE));
        let line = format!("{} goals · {}{}", m.met, pct(m.rate()), loa_note(m));
        s.text(cx, top - 8.0, line, mid(11.0, MUTED));
        s.raw("</g>");
    }
    s.raw(confetti_burst((W, H), (a, 150.0), progress, 70, 11));
    s.raw("</svg>");
    s.0
}

/// Animated podium reveal with a confetti burst, looping forever.
pub fn podium_gif(w: &Wrapped, people: &People) -> Result<Vec<u8>, Error> {
    let (base_w, base_h, mut scale) = (600u32, 380u32, 1.0_f64);
    loop {
        let out_w = js_round(base_w as f64 * scale).max(1.0) as u32;
        let out_h = js_round(base_h as f64 * scale).max(1.0) as u32;
        let progress = |i: usize| i as f64 / (PODIUM_FRAMES - 1) as f64;
        let svgs: Vec<String> = (0..PODIUM_FRAMES)
            .map(|i| podium_frame_svg(w, people, progress(i), out_w, out_h))
            .collect();
        let mut delays = vec![PODIUM_FRAME_CS; PODIUM_FRAMES];
        delays[PODIUM_FRAMES - 1] = PODIUM_FRAME_CS * (1 + PODIUM_FINAL_HOLD);
        let bytes = encode_svgs(out_w, out_h, &svgs, &delays)?;
        if bytes.len() < MAX_GIF_BYTES || scale <= 0.1 {
            return Ok(bytes);
        }
        scale = (scale * 0.75).max(0.1);
    }
}

pub fn standings_png(w: &Wrapped) -> Result<Vec<u8>, Error> {
    let (top, hdr, row_h) = (58.0, 30.0, 34.0);
    let h = (top + hdr + w.members.len() as f64 * row_h + 40.0) as u32;
    render_png(600, h, |s| {
        let title = format!("{} final standings", w.season_name);
        s.text(15.0, 34.0, title, b(20.0, WHITE));
        s.rect(15.0, top, 570.0, hdr, 0.0, DARK);
        let hy = top + 20.0;
        s.text(35.0, hy, "#", bm(11.0, TEXT));
        s.text(64.0, hy, "Name", b(11.0, TEXT));
        s.text(238.0, hy, "Goals", bm(11.0, TEXT));
        s.text(294.0, hy, "LOA", bm(11.0, TEXT));
        s.text(354.0, hy, "Missed", bm(11.0, TEXT));
        s.text(418.0, hy, "Rate", bm(11.0, TEXT));
        s.text(510.0, hy, "Workouts", bm(11.0, TEXT));
        let last = w.members.len() - 1;
        for (i, m) in w.ranked().enumerate() {
            let y = top + hdr + i as f64 * row_h;
            let ty = y + 22.0;
            let fill = if i == last {
                "#3a2222"
            } else if i % 2 == 1 {
                CARD
            } else {
                BG
            };
            s.rect(15.0, y, 570.0, row_h, 0.0, fill);
            if m.place <= 3 {
                s.raw(medal(33.0, y + 17.0, 11.0, m.place));
            } else {
                s.text(33.0, ty, m.place.to_string(), bm(13.0, DIM));
            }
            let width = if i == last { 100.0 } else { 158.0 };
            let name_size = fit_font(&m.name, width, 13.0, 9.0);
            s.text(64.0, ty, &m.name, b(name_size, WHITE));
            if i == last {
                let bx = 64.0 + text_width(&m.name, name_size) + 7.0;
                s.rect(bx, y + 9.0, 40.0, 16.0, 8.0, RED);
                s.text(bx + 20.0, y + 21.0, "LAST", bm(9.0, WHITE));
            }
            let loa = if m.loa_weeks > 0 {
                m.loa_weeks.to_string()
            } else {
                "—".into()
            };
            s.text(238.0, ty, m.met.to_string(), bm(14.0, GREEN));
            s.text(294.0, ty, loa, bm(14.0, BLUE));
            s.text(354.0, ty, m.missed.to_string(), bm(14.0, RED));
            s.text(418.0, ty, pct(m.rate()), bm(13.0, rate_color(m.rate())));
            s.text(510.0, ty, m.total.to_string(), mid(14.0, TEXT));
        }
        s.text(15.0, h as f64 - 14.0, STANDINGS_NOTE, t(11.0, MUTED));
    })
}

pub fn race_size(w: &Wrapped) -> (u32, u32) {
    (600, 94 + w.members.len() as u32 * 42 + 72)
}

pub(super) enum RaceFrame {
    Week { wi: usize, t: f64 },
    Confetti { progress: f64 },
}

fn race_row_for(week: &RaceWeek, member: usize) -> Option<&RaceRow> {
    week.rows.iter().find(|row| row.member == member)
}

fn leader_slot(w: &Wrapped, leader: usize) -> f64 {
    w.standings.iter().position(|&mi| mi == leader).unwrap_or(0) as f64
}

pub(super) fn race_frame_svg(w: &Wrapped, frame: &RaceFrame, out_w: u32, out_h: u32) -> String {
    let (base_w, base_h) = race_size(w);
    let (wf, hf, n) = (base_w as f64, base_h as f64, w.members.len());
    let (wi, time, confetti) = match *frame {
        RaceFrame::Week { wi, t } => (wi, t, None),
        RaceFrame::Confetti { progress } => (w.weeks.len() - 1, 1.0, Some(progress)),
    };
    let e = if time < 0.5 {
        2.0 * time * time
    } else {
        1.0 - (-2.0 * time + 2.0).powi(2) / 2.0
    };
    let (top, row_h) = (92.0, 42.0);
    let week = &w.weeks[wi];
    let cur = &w.race[wi];
    let prev = wi.checked_sub(1).map(|p| &w.race[p]);
    let mut s = Svg::scaled(base_w, base_h, out_w, out_h);
    s.text(18.0, 32.0, "Who led, week by week", b(20.0, WHITE));
    let (ws, we) = (fmt_date(&week.start), fmt_date(&week.end));
    let range = format!("Week {} of {} · {ws} – {we}", wi + 1, w.weeks.len());
    s.text(18.0, 54.0, range, t(12.0, MUTED));
    s.circle(22.0, 70.0, 4.5, GREEN);
    s.text(31.0, 74.0, "goals met", t(10.5, MUTED));
    s.ring(106.0, 70.0, 4.5, BLUE, 2.0, "none");
    s.text(115.0, 74.0, "LOA week", t(10.5, MUTED));
    s.text(190.0, 74.0, RANK_NOTE, t(10.5, MUTED));
    s.text(wf - 18.0, 56.0, format!("W{}", wi + 1), be(38.0, LINE));
    if confetti.is_some() {
        // Caption under the week watermark, clear of it and above the first row.
        s.text(wf - 18.0, 80.0, "Champion!", be(14.0, GOLD));
        let (w, h, y) = (wf - 16.0, row_h - 4.0, top + 2.0);
        s.raw(format!(r##"<rect x="8" y="{y:.1}" width="{w:.1}" height="{h:.1}" rx="8" fill="{GOLD}" fill-opacity="0.13" stroke="{GOLD}" stroke-width="1.5"/>"##));
    }
    let slots = w.weeks.len().max(1);
    let (x0, step, label_x) = (158.0, (300.0 / slots as f64).min(18.0), wf - 18.0);
    let radius = (step * 0.34).clamp(2.2, 6.0);
    for (slot, &mi) in w.standings.iter().enumerate() {
        let (m, y) = (&w.members[mi], top + slot as f64 * row_h);
        let cy = y + row_h / 2.0;
        let name_size = fit_font(&m.name, 104.0, 14.0, 8.5);
        s.text(148.0, cy + name_size * 0.35, &m.name, be(name_size, WHITE));
        let (pg, pl) = prev
            .and_then(|week| race_row_for(week, mi))
            .map_or((0.0, 0.0), |r| (r.goals as f64, r.loa_weeks as f64));
        let (cg, cl) =
            race_row_for(cur, mi).map_or((0.0, 0.0), |r| (r.goals as f64, r.loa_weeks as f64));
        let goals = (js_round(pg + (cg - pg) * e).max(0.0) as usize).min(slots);
        let loa = (js_round(pl + (cl - pl) * e).max(0.0) as usize).min(slots - goals);
        for k in 0..slots {
            let cx = x0 + step * (k as f64 + 0.5);
            if k < goals {
                s.circle(cx, cy, radius, m.color);
            } else if k < goals + loa {
                s.ring(cx, cy, radius, BLUE, (radius * 0.32).max(1.5), BG);
            } else {
                s.raw(format!(r##"<circle cx="{cx:.1}" cy="{cy:.1}" r="{radius:.1}" fill="{LINE}" fill-opacity="0.42"/>"##));
            }
        }
        s.text(label_x, cy + 5.0, goals.to_string(), be(15.0, WHITE));
    }
    let cur_slot = leader_slot(w, cur.leader());
    let prev_slot = prev.map_or(cur_slot, |p| leader_slot(w, p.leader()));
    let crown_y = top + (prev_slot + (cur_slot - prev_slot) * e) * row_h + row_h / 2.0 - 10.0;
    s.raw(crown(14.0, crown_y, 20.0, GOLD));
    let footer_top = top + n as f64 * row_h + 14.0;
    let (timeline_y, step_w) = (footer_top + 26.0, (wf - 36.0) / slots as f64);
    let r = (step_w * 0.28).clamp(3.0, 7.0);
    s.text(18.0, footer_top + 2.0, "Leader each week", t(11.0, MUTED));
    for (k, race_week) in w.race.iter().enumerate() {
        let cx = 18.0 + step_w * (k as f64 + 0.5);
        let color = w.members[race_week.leader()].color;
        if k > wi {
            s.ring(cx, timeline_y, r, LINE, 2.0, "none");
            continue;
        }
        s.circle(cx, timeline_y, r, color);
        if k == wi {
            s.ring(cx, timeline_y, r + 2.5, WHITE, 1.5, "none");
        }
    }
    if let Some(progress) = confetti {
        let origin = (wf / 2.0, top + row_h / 2.0);
        s.raw(confetti_burst((wf, hf), origin, progress, 90, 5));
    }
    s.raw("</svg>");
    s.0
}

fn encode_svgs(width: u32, height: u32, svgs: &[String], delays: &[u16]) -> Result<Vec<u8>, Error> {
    let pngs = par_map(svgs, |svg| render_svg_to_png(svg, width, height))
        .into_iter()
        .collect::<Result<Vec<_>, _>>()?;
    encode_gif(&pngs, delays)
}

/// Dot-bar race of cumulative goals per week with a confetti finish. Shrinks the
/// resolution and drops tween frames if the encoded GIF would exceed [`MAX_GIF_BYTES`].
pub fn race_gif(w: &Wrapped) -> Result<Vec<u8>, Error> {
    let (base_w, base_h) = race_size(w);
    let (mut scale, mut tween) = (1.0_f64, RACE_TWEEN_FRAMES);
    loop {
        let out_w = js_round(base_w as f64 * scale).max(1.0) as u32;
        let out_h = js_round(base_h as f64 * scale).max(1.0) as u32;
        let bytes = race_gif_at(w, out_w, out_h, tween)?;
        if bytes.len() < MAX_GIF_BYTES || (scale <= 0.06 && tween == 1) {
            return Ok(bytes);
        }
        let ratio = (MAX_GIF_BYTES as f64 / bytes.len() as f64)
            .sqrt()
            .clamp(0.4, 0.85);
        scale = (scale * ratio).max(0.05);
        if scale < 0.5 && tween > 1 {
            tween = (tween * 2 / 3).max(1);
        }
    }
}

fn race_gif_at(w: &Wrapped, width: u32, height: u32, tween: usize) -> Result<Vec<u8>, Error> {
    let mut frames = Vec::new();
    let mut delays = Vec::new();
    for wi in 0..w.weeks.len() {
        for f in 1..=tween {
            frames.push(RaceFrame::Week {
                wi,
                t: f as f64 / tween as f64,
            });
            let hold = if f == tween { 1 + RACE_WEEK_HOLD } else { 1 };
            delays.push(RACE_FRAME_CS * hold);
        }
    }
    for i in 0..RACE_CONFETTI_FRAMES {
        let progress = (i + 1) as f64 / RACE_CONFETTI_FRAMES as f64;
        frames.push(RaceFrame::Confetti { progress });
        let hold = if i + 1 == RACE_CONFETTI_FRAMES {
            1 + RACE_FINAL_HOLD
        } else {
            1
        };
        delays.push(RACE_FRAME_CS * hold);
    }
    let svgs: Vec<String> = frames
        .iter()
        .map(|f| race_frame_svg(w, f, width, height))
        .collect();
    encode_svgs(width, height, &svgs, &delays)
}

/// Encodes PNG frames as a looping GIF with the shared image encoder.
fn encode_gif(pngs: &[Vec<u8>], delays: &[u16]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut encoder = GifEncoder::new_with_speed(&mut out, 30);
    encoder.set_repeat(GifRepeat::Infinite)?;
    let frames = pngs.iter().zip(delays).map(|(png, &delay)| {
        let pixels = image::load_from_memory(png)?.to_rgba8();
        let delay = Delay::from_numer_denom_ms(u32::from(delay) * 10, 1);
        Ok(Frame::from_parts(pixels, 0, 0, delay))
    });
    encoder.try_encode_frames(frames)?;
    drop(encoder);
    Ok(out)
}

/// Maps `items` in order, split across the available cores.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = items.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        items
            .chunks(chunk)
            .map(|part| scope.spawn(|| part.iter().map(&f).collect::<Vec<R>>()))
            .collect::<Vec<_>>()
            .into_iter()
            .flat_map(|handle| handle.join().expect("SVG frame worker panicked"))
            .collect()
    })
}

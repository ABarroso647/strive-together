use std::io::Cursor;
use std::sync::Arc;

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, DynamicImage, Frame, ImageFormat, RgbImage, RgbaImage};
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree, fontdb::Source};
use twemoji_assets::svg::SvgTwemojiAsset;
use unicode_width::UnicodeWidthStr;

use crate::media;
use crate::palette;

const COMMAND_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/><rect x="9" y="2.5" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/><rect x="2.5" y="9" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/><rect x="9" y="9" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/></svg>"##;

fn emoji_asset(symbol: &str) -> Option<&'static SvgTwemojiAsset> {
    let symbol = symbol.trim();
    if symbol.is_empty() {
        return None;
    }
    SvgTwemojiAsset::from_emoji(symbol).or_else(|| {
        let stripped = symbol.replace('\u{fe0f}', "");
        SvgTwemojiAsset::from_emoji(&stripped)
    })
}

fn glyph_image_symbol(symbol: &str) -> bool {
    symbol.trim() == "⌗" || emoji_asset(symbol).is_some()
}

const MONO: &[u8] = include_bytes!("fonts/DejaVuSansMono.ttf");
const MONO_BOLD: &[u8] = include_bytes!("fonts/DejaVuSansMono-Bold.ttf");

pub const CELL_W: u32 = 10;
pub const CELL_H: u32 = 20;
const FONT_SIZE: f64 = CELL_W as f64 * 2048.0 / 1233.0;
const BASELINE: u32 = 15;

#[derive(Debug, Clone, PartialEq)]
pub struct ShotCell {
    pub symbol: String,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
    pub underline: bool,
    pub wide: bool,
}

/// A placement already clipped to the feed viewport by `app::place_image`.
#[derive(Clone)]
pub struct ShotImage {
    pub col: u16,
    pub row: i32,
    pub cols: u16,
    pub rows: u16,
    pub full_cols: u16,
    pub full_rows: u16,
    pub skip_rows: u16,
    pub image: DynamicImage,
}

pub struct Capture {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<ShotCell>,
    pub images: Vec<ShotImage>,
}

fn rgb(color: Color, default: [u8; 3]) -> [u8; 3] {
    match color {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => default,
    }
}

impl Capture {
    pub fn from_buffer(buffer: &Buffer, images: Vec<ShotImage>) -> Self {
        let area = buffer.area;
        let mut cells = Vec::with_capacity(usize::from(area.width) * usize::from(area.height));
        for y in 0..area.height {
            for x in 0..area.width {
                let cell = &buffer[(x, y)];
                let style = cell.style();
                let symbol = cell.symbol().to_string();
                cells.push(ShotCell {
                    wide: symbol.width() > 1,
                    symbol,
                    fg: rgb(style.fg.unwrap_or(Color::Reset), palette::TEXT_RGB),
                    bg: rgb(style.bg.unwrap_or(Color::Reset), palette::BG_RGB),
                    bold: style.add_modifier.contains(Modifier::BOLD),
                    underline: style.add_modifier.contains(Modifier::UNDERLINED),
                });
            }
        }
        Self {
            cols: area.width,
            rows: area.height,
            cells,
            images,
        }
    }

    fn cell(&self, x: u16, y: u16) -> &ShotCell {
        &self.cells[usize::from(y) * usize::from(self.cols) + usize::from(x)]
    }
}

fn button_color(bg: [u8; 3]) -> Option<[u8; 3]> {
    [
        palette::BUTTON_PRIMARY,
        palette::BUTTON_SECONDARY,
        palette::BUTTON_SUCCESS,
    ]
    .into_iter()
    .map(palette::rgb)
    .find(|color| *color == bg)
}

pub fn render(capture: &Capture) -> RgbImage {
    let width = u32::from(capture.cols) * CELL_W;
    let height = u32::from(capture.rows) * CELL_H;
    let mut svg =
        format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">"##);
    let mut buttons = Vec::new();
    for y in 0..capture.rows {
        let mut x = 0;
        while x < capture.cols {
            let bg = capture.cell(x, y).bg;
            let start = x;
            while x < capture.cols && capture.cell(x, y).bg == bg {
                x += 1;
            }
            if button_color(bg).is_some() {
                let label: String = (start..x)
                    .map(|cx| capture.cell(cx, y).symbol.as_str())
                    .collect::<String>();
                buttons.push((y, start, x, bg, label.trim().to_string()));
                continue;
            }
            svg.push_str(&format!(
                r##"<rect x="{}" y="{}" width="{}" height="{}" fill="#{:02x}{:02x}{:02x}"/>"##,
                u32::from(start) * CELL_W,
                u32::from(y) * CELL_H,
                u32::from(x - start) * CELL_W,
                CELL_H,
                bg[0],
                bg[1],
                bg[2]
            ));
        }
    }
    for (y, start, end, bg, label) in &buttons {
        let px = u32::from(*start) * CELL_W;
        let py = u32::from(*y) * CELL_H;
        let run_w = u32::from(*end - *start) * CELL_W;
        svg.push_str(&format!(
            r##"<rect x="{px}" y="{py}" width="{run_w}" height="{CELL_H}" rx="6" ry="6" fill="#{:02x}{:02x}{:02x}"/>"##,
            bg[0], bg[1], bg[2]
        ));
        if !label.is_empty() {
            svg.push_str(&format!(
                r##"<text x="{}" y="{}" text-anchor="middle" font-family="DejaVu Sans Mono" font-size="{FONT_SIZE:.2}" font-weight="bold" fill="#ffffff" xml:space="preserve">{}</text>"##,
                px + run_w / 2,
                py + BASELINE,
                gym_tracker_bot::images::escape_svg(label)
            ));
        }
    }
    for y in 0..capture.rows {
        let mut x = 0;
        while x < capture.cols {
            let cell = capture.cell(x, y);
            if cell.symbol.trim().is_empty()
                || cell.wide
                || glyph_image_symbol(&cell.symbol)
                || button_color(cell.bg).is_some()
            {
                x += 1;
                continue;
            }
            let (fg, bold, underline) = (cell.fg, cell.bold, cell.underline);
            let start = x;
            let mut text = String::new();
            while x < capture.cols {
                let next = capture.cell(x, y);
                if next.symbol.trim().is_empty()
                    || next.wide
                    || glyph_image_symbol(&next.symbol)
                    || button_color(next.bg).is_some()
                    || next.fg != fg
                    || next.bold != bold
                    || next.underline != underline
                {
                    break;
                }
                text.push_str(&next.symbol);
                x += 1;
            }
            let px = u32::from(start) * CELL_W;
            let py = u32::from(y) * CELL_H + BASELINE;
            let weight = if bold { "bold" } else { "normal" };
            svg.push_str(&format!(
                r##"<text x="{px}" y="{py}" font-family="DejaVu Sans Mono" font-size="{FONT_SIZE:.2}" font-weight="{weight}" fill="#{:02x}{:02x}{:02x}" xml:space="preserve">{}</text>"##,
                fg[0],
                fg[1],
                fg[2],
                gym_tracker_bot::images::escape_svg(&text)
            ));
            if underline {
                svg.push_str(&format!(
                    r##"<rect x="{px}" y="{}" width="{}" height="1" fill="#{:02x}{:02x}{:02x}"/>"##,
                    py + 2,
                    u32::from(x - start) * CELL_W,
                    fg[0],
                    fg[1],
                    fg[2]
                ));
            }
        }
    }
    svg.push_str("</svg>");
    let mut canvas = rasterize(&svg, width, height);
    draw_glyph_images(&mut canvas, capture);
    for placed in &capture.images {
        composite(&mut canvas, placed);
    }
    canvas
}

fn rasterize_transparent(svg: &str, width: u32, height: u32) -> RgbaImage {
    let options = Options::default();
    let tree = Tree::from_str(svg, &options).expect("glyph SVG should parse");
    let mut pixmap = Pixmap::new(width, height).expect("glyph pixmap allocates");
    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
    let png = pixmap.encode_png().expect("glyph pixmap encodes");
    image::load_from_memory(&png)
        .expect("glyph pixmap decodes")
        .to_rgba8()
}

fn draw_glyph_images(canvas: &mut RgbImage, capture: &Capture) {
    for y in 0..capture.rows {
        for x in 0..capture.cols {
            let cell = capture.cell(x, y);
            let symbol = cell.symbol.trim();
            if let Some(asset) = emoji_asset(symbol) {
                let cols = if cell.wide { 2 } else { 1 };
                let width = cols * CELL_W;
                let layer = rasterize_transparent(&asset, width, CELL_H);
                media::blend_over(
                    canvas,
                    &layer,
                    i32::from(x) * CELL_W as i32,
                    i32::from(y) * CELL_H as i32,
                    0,
                    width,
                    CELL_H,
                );
            } else if symbol == "⌗" {
                let layer = rasterize_transparent(COMMAND_ICON, CELL_W, CELL_H);
                media::blend_over(
                    canvas,
                    &layer,
                    i32::from(x) * CELL_W as i32,
                    i32::from(y) * CELL_H as i32,
                    0,
                    CELL_W,
                    CELL_H,
                );
            }
        }
    }
}

fn rasterize(svg: &str, width: u32, height: u32) -> RgbImage {
    let mut options = Options::default();
    let fontdb = options.fontdb_mut();
    fontdb.load_font_source(Source::Binary(Arc::new(MONO)));
    fontdb.load_font_source(Source::Binary(Arc::new(MONO_BOLD)));
    fontdb.set_sans_serif_family("DejaVu Sans Mono");
    let tree = Tree::from_str(svg, &options).expect("shot SVG should parse");
    let mut pixmap = Pixmap::new(width, height).expect("shot pixmap allocates");
    pixmap.fill(resvg::tiny_skia::Color::from_rgba8(
        palette::BG_RGB[0],
        palette::BG_RGB[1],
        palette::BG_RGB[2],
        255,
    ));
    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
    let png = pixmap.encode_png().expect("shot pixmap encodes");
    image::load_from_memory(&png)
        .expect("shot pixmap decodes")
        .to_rgb8()
}

fn composite(canvas: &mut RgbImage, placed: &ShotImage) {
    let (fw, fh) = (
        u32::from(placed.full_cols) * CELL_W,
        u32::from(placed.full_rows) * CELL_H,
    );
    let layer = media::fit_in_box(&placed.image, fw, fh);
    let source_y = u32::from(placed.skip_rows) * CELL_H;
    media::blend_over(
        canvas,
        &layer,
        i32::from(placed.col) * CELL_W as i32,
        placed.row * CELL_H as i32,
        source_y,
        u32::from(placed.cols) * CELL_W,
        u32::from(placed.rows) * CELL_H,
    );
}

#[cfg(test)]
fn glyph_bitmap(symbol: &str) -> RgbImage {
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><text x="0" y="{BASELINE}" font-family="DejaVu Sans Mono" font-size="{FONT_SIZE:.2}" fill="#ffffff" xml:space="preserve">{}</text></svg>"##,
        gym_tracker_bot::images::escape_svg(symbol)
    );
    rasterize(&svg, 20, 20)
}

/// Whether the bundled mono font draws `symbol` (space and empty cells are always covered).
#[cfg(test)]
pub fn glyph_renders(symbol: &str) -> bool {
    let symbol = symbol.trim();
    if symbol.is_empty() {
        return true;
    }
    glyph_bitmap(symbol) != glyph_bitmap("\u{10fffd}")
}

pub fn png(capture: &Capture) -> Vec<u8> {
    let image = render(capture);
    let mut bytes = Vec::new();
    DynamicImage::ImageRgb8(image)
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("shot PNG encodes");
    bytes
}

pub fn write_png(capture: &Capture, path: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, png(capture))
}

const GIF_PALETTE: [[u8; 3]; 16] = [
    palette::BG_RGB,
    palette::TEXT_RGB,
    [0x94, 0x9b, 0xa4],
    [0xf2, 0xf3, 0xf5],
    [0x58, 0x65, 0xf2],
    [0x54, 0x6c, 0xeb],
    [0x3d, 0x42, 0x70],
    [0xc9, 0xcd, 0xfb],
    [0x00, 0xa8, 0xfc],
    [0x2b, 0x2d, 0x31],
    [0x3f, 0x41, 0x47],
    [0x6d, 0x6f, 0x78],
    [0x38, 0x3a, 0x40],
    [0x37, 0x3a, 0x5c],
    [0x00, 0x00, 0x00],
    [0xff, 0xff, 0xff],
];

pub fn gif(captures: &[Capture]) -> Vec<u8> {
    let mut lut = vec![0usize; 4096];
    for r in 0..16usize {
        for g in 0..16usize {
            for b in 0..16usize {
                let px = [r as i32 * 17, g as i32 * 17, b as i32 * 17];
                let mut best = (usize::MAX, 0usize);
                for (i, color) in GIF_PALETTE.iter().enumerate() {
                    let d: i32 = (0..3).map(|c| (px[c] - i32::from(color[c])).pow(2)).sum();
                    if (d as usize) < best.0 {
                        best = (d as usize, i);
                    }
                }
                lut[(r << 8) | (g << 4) | b] = best.1;
            }
        }
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for capture in captures {
            let image = render(capture);
            let mut rgba = RgbaImage::new(image.width(), image.height());
            for (x, y, px) in image.enumerate_pixels() {
                let idx = lut[((usize::from(px[0]) >> 4) << 8)
                    | ((usize::from(px[1]) >> 4) << 4)
                    | (usize::from(px[2]) >> 4)];
                let c = GIF_PALETTE[idx];
                rgba.put_pixel(x, y, image::Rgba([c[0], c[1], c[2], 255]));
            }
            let frame = Frame::from_parts(rgba, 0, 0, Delay::from_numer_denom_ms(120, 1));
            encoder.encode_frame(frame).unwrap();
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::Bot;
    use crate::fixture::app;
    use crate::images::Images;
    use gym_tracker_bot::core::Post;
    use gym_tracker_bot::sim::{Author, Driver, Event, Sim, scenarios};
    use image::Rgb;
    use ratatui::style::Style;
    use std::time::Instant;

    #[test]
    fn raster_sizes_and_character_cells() {
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 2, 1));
        buffer.set_string(
            0,
            0,
            "A",
            Style::default()
                .fg(Color::Rgb(1, 2, 3))
                .bg(Color::Rgb(4, 5, 6)),
        );
        let capture = Capture::from_buffer(&buffer, Vec::new());
        let image = render(&capture);
        assert_eq!((image.width(), image.height()), (2 * CELL_W, CELL_H));
        assert_eq!(capture.cell(0, 0).fg, [1, 2, 3]);
        assert_eq!(capture.cell(1, 0).fg, palette::TEXT_RGB);
        assert_eq!(capture.cell(0, 0).bg, [4, 5, 6]);
    }

    #[test]
    fn shots_are_deterministic_and_cell_sized() {
        let t = Instant::now();
        let mut app = app(true);
        let first = app.capture(40, 12, t);
        let second = app.capture(40, 12, t);
        let a = png(&first);
        let b = png(&second);
        assert_eq!(a, b);
        let image = image::load_from_memory(&a).unwrap();
        assert_eq!((image.width(), image.height()), (40 * CELL_W, 12 * CELL_H));
    }

    #[test]
    fn image_placements_composite_inside_their_cell_rect() {
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 20, 10));
        for y in 0..10 {
            for x in 0..20 {
                buffer[(x, y)].set_style(Style::default().fg(palette::TEXT).bg(palette::BG));
            }
        }
        let solid = DynamicImage::ImageRgb8(RgbImage::from_pixel(20, 20, Rgb([255, 0, 255])));
        let capture = Capture::from_buffer(
            &buffer,
            vec![ShotImage {
                col: 4,
                row: 2,
                cols: 4,
                rows: 2,
                full_cols: 4,
                full_rows: 2,
                skip_rows: 0,
                image: solid,
            }],
        );
        let image = render(&capture);
        let bg = palette::BG_RGB;
        assert_eq!(image.get_pixel(4 * CELL_W, 2 * CELL_H).0, [255, 0, 255]);
        assert_eq!(
            image
                .get_pixel(4 * CELL_W + 4 * CELL_W - 1, 2 * CELL_H + 2 * CELL_H - 1)
                .0,
            [255, 0, 255]
        );
        assert_eq!(image.get_pixel(4 * CELL_W - 1, 2 * CELL_H).0, bg);
        assert_eq!(image.get_pixel(4 * CELL_W, 2 * CELL_H + 2 * CELL_H).0, bg);

        let t = Instant::now();
        let mut picker = ratatui_image::picker::Picker::halfblocks();
        picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
        let mut sim = Sim::demo();
        let users = sim.users();
        sim.run_line(&users[1], "/gym log push image:bench.png");
        let mut app = crate::app::App::new(
            Box::new(sim),
            Images::new(picker),
            1.0,
            true,
            Bot::default(),
        );
        let capture = app.capture(80, 40, t);
        assert!(capture.images.iter().any(|i| i.col == 8 && i.cols > 10));
    }

    #[test]
    fn bold_underline_and_colors_rasterize() {
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 8, 1));
        let color = Style::default()
            .fg(Color::Rgb(255, 0, 0))
            .bg(Color::Rgb(0, 0, 255));
        buffer.set_string(1, 0, "MM", color.add_modifier(Modifier::BOLD));
        buffer.set_string(4, 0, "MM", color);
        buffer.set_string(7, 0, "M", color.add_modifier(Modifier::UNDERLINED));
        let capture = Capture::from_buffer(&buffer, Vec::new());
        let image = render(&capture);
        let count = |x0: u32, x1: u32, target: [u8; 3]| {
            (0..CELL_H)
                .flat_map(|y| (x0..x1).map(move |x| (x, y)))
                .filter(|&(x, y)| image.get_pixel(x, y).0 == target)
                .count()
        };
        let red = [255, 0, 0];
        let blue = [0, 0, 255];
        assert!(count(CELL_W, 3 * CELL_W, red) > 0);
        assert!(count(CELL_W, 3 * CELL_W, blue) > 0);
        assert!(count(CELL_W, 3 * CELL_W, red) > count(4 * CELL_W, 6 * CELL_W, red));
        let underline_y = BASELINE + 2;
        assert!((7 * CELL_W..8 * CELL_W).any(|x| image.get_pixel(x, underline_y).0 == red));
    }

    #[test]
    fn twemoji_assets_crate_covers_emoji_beyond_the_old_subset() {
        for emoji in ["❤️‍🔥", "🏳️‍🌈", "👍🏽", "🇺🇸", "1️⃣", "🫠", "🧑‍🔬"]
        {
            assert!(emoji_asset(emoji).is_some(), "{emoji}");
        }
        assert!(emoji_asset("A").is_none());
    }

    #[test]
    fn image_taker_draws_prompt_buttons_rounded_and_only_for_owner() {
        use gym_tracker_bot::core::respond::{Button, ButtonStyle};

        let t = Instant::now();
        let at = crate::fixture::now();
        let events = vec![
            Event::Clock(at),
            crate::fixture::command("Adam", "/gym loa request 1"),
            crate::fixture::prompt_event(
                1,
                "Adam",
                "Post a leave vote?",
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
                ],
            ),
        ];
        struct PromptDriver {
            events: Vec<Event>,
            at: chrono::DateTime<chrono::Utc>,
            users: Vec<String>,
        }
        impl Driver for PromptDriver {
            fn users(&self) -> Vec<String> {
                self.users.clone()
            }
            fn now(&self) -> chrono::DateTime<chrono::Utc> {
                self.at
            }
            fn history(&self) -> &[Event] {
                &self.events
            }
            fn mention(&self, _: u64) -> Option<String> {
                None
            }
            fn run_line(&mut self, _: &str, _: &str) -> Vec<Event> {
                Vec::new()
            }
        }
        let app_with = |events: Vec<Event>, users: Vec<String>| {
            let mut picker = ratatui_image::picker::Picker::halfblocks();
            picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
            crate::app::App::new(
                Box::new(PromptDriver { events, at, users }),
                Images::new(picker),
                1.0,
                true,
                Bot::default(),
            )
        };
        let mut app = app_with(events.clone(), vec!["Adam".into()]);
        let capture = app.capture(120, 30, t);
        let button_colors = [[0x58, 0x65, 0xf2], [0x4e, 0x50, 0x58], [0x24, 0x80, 0x46]];
        for color in button_colors {
            assert!(
                capture.cells.iter().any(|cell| cell.bg == color),
                "button style {color:?} missing from cells"
            );
        }
        let image = render(&capture);
        for (name, color) in [
            ("primary", button_colors[0]),
            ("secondary", button_colors[1]),
            ("success", button_colors[2]),
        ] {
            assert!(
                image.pixels().any(|pixel| pixel.0 == color),
                "missing {name} button pixels"
            );
        }
        let primary = [0x58, 0x65, 0xf2];
        let mut start = None;
        for y in 0..capture.rows {
            for x in 0..capture.cols {
                let cell = capture.cell(x, y);
                if cell.bg == primary && !cell.symbol.trim().is_empty() {
                    start.get_or_insert((y, x));
                }
            }
        }
        let (row, col) = start.expect("primary button cells");
        let mut end = col;
        while end < capture.cols && capture.cell(end, row).bg == primary {
            end += 1;
        }
        let (x0, y0) = (u32::from(col) * CELL_W, u32::from(row) * CELL_H);
        let run_w = u32::from(end - col) * CELL_W;
        assert_eq!(
            image.get_pixel(x0, y0).0,
            palette::BG_RGB,
            "rounded button corner"
        );
        assert_eq!(image.get_pixel(x0 + 2, y0 + 10).0, primary);
        assert!(
            (x0..x0 + run_w).any(|x| (y0..y0 + CELL_H).any(|y| {
                let p = image.get_pixel(x, y).0;
                p[0] > 230 && p[1] > 230 && p[2] > 230
            })),
            "white label pixels missing"
        );

        let mut other = app_with(events, vec!["Jess".into(), "Adam".into()]);
        let other_capture = other.capture(120, 30, t);
        assert!(
            !other_capture
                .cells
                .iter()
                .any(|cell| button_colors.contains(&cell.bg)),
            "prompt buttons must be hidden from another viewer"
        );
    }

    fn check_capture_glyphs(capture: &Capture) {
        assert!(glyph_renders("A"));
        assert!(!glyph_renders("\u{10fffd}"));
        assert!(!glyph_renders("💪"));
        for y in 0..capture.rows {
            for x in 0..capture.cols {
                let cell =
                    &capture.cells[usize::from(y) * usize::from(capture.cols) + usize::from(x)];
                let symbol = cell.symbol.trim();
                if symbol.is_empty()
                    || symbol
                        .chars()
                        .all(|ch| matches!(ch, '\u{fe0f}' | '\u{fe0e}'))
                {
                    continue;
                }
                if glyph_renders(symbol) || emoji_asset(symbol).is_some() || symbol == "⌗" {
                    continue;
                }
                panic!(
                    "missing glyph {symbol:?} at {x},{y}: not in DejaVu Sans Mono or twemoji-assets"
                );
            }
        }
    }

    #[test]
    fn image_taker_has_no_missing_glyphs_and_draws_emoji_and_command_icon() {
        let t = Instant::now();
        let at = crate::fixture::now();
        let content = "💪 📷 🚩 ✅ ❌ 🗑️ 🏖️ 🏁 🔥 🎯 🪪 🪦 📈 🏆 📊 👇 🙂 📎";
        let events = vec![
            Event::Clock(at),
            Event::Command {
                user: "Adam".into(),
                line: "/gym log push".into(),
            },
            Event::Post {
                id: 1,
                author: Author::Bot,
                post: Post {
                    content: content.into(),
                    files: Vec::new(),
                    react_with: Vec::new(),
                },
            },
        ];
        struct EmojiDriver {
            events: Vec<Event>,
            at: chrono::DateTime<chrono::Utc>,
        }
        impl Driver for EmojiDriver {
            fn users(&self) -> Vec<String> {
                vec!["Adam".into()]
            }
            fn now(&self) -> chrono::DateTime<chrono::Utc> {
                self.at
            }
            fn history(&self) -> &[Event] {
                &self.events
            }
            fn mention(&self, _: u64) -> Option<String> {
                None
            }
            fn run_line(&mut self, _: &str, _: &str) -> Vec<Event> {
                Vec::new()
            }
        }
        let mut picker = ratatui_image::picker::Picker::halfblocks();
        picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
        let mut app = crate::app::App::new(
            Box::new(EmojiDriver {
                events: events.clone(),
                at,
            }),
            Images::new(picker),
            1.0,
            true,
            Bot::default(),
        );
        let capture = app.capture(120, 30, t);
        check_capture_glyphs(&capture);
        assert!(
            capture.cells.iter().any(|cell| cell.symbol.trim() == "⌗"),
            "command icon cell missing"
        );
        let image = render(&capture);
        assert!(
            image.pixels().any(|p| {
                (p.0[0] as i16 - 0x54).abs() < 12
                    && (p.0[1] as i16 - 0x6c).abs() < 12
                    && (p.0[2] as i16 - 0xeb).abs() < 12
            }),
            "command icon blue pixels missing"
        );
        assert!(
            image
                .pixels()
                .any(|p| p.0[0] > 180 && p.0[1] < 140 && p.0[2] < 100),
            "Twemoji colour pixels missing"
        );
        for y in 0..capture.rows {
            for x in 0..capture.cols {
                let cell = capture.cell(x, y);
                let symbol = cell.symbol.trim();
                if emoji_asset(symbol).is_none() || symbol.is_empty() {
                    continue;
                }
                let width = if cell.wide { 2 * CELL_W } else { CELL_W };
                let x0 = u32::from(x) * CELL_W;
                let y0 = u32::from(y) * CELL_H;
                assert!(
                    (x0..(x0 + width).min(image.width()))
                        .any(|px| (y0..(y0 + CELL_H).min(image.height()))
                            .any(|py| image.get_pixel(px, py).0 != cell.bg)),
                    "emoji {symbol:?} at {x},{y} was not drawn"
                );
            }
        }
        for scenario in scenarios() {
            let mut picker = ratatui_image::picker::Picker::halfblocks();
            picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
            let mut app = crate::app::App::new(
                Box::new((scenario.build)()),
                Images::new(picker),
                1.0,
                true,
                Bot::default(),
            );
            let capture = app.capture(140, 45, t);
            check_capture_glyphs(&capture);
        }
    }

    #[test]
    fn images_clip_to_the_message_viewport() {
        let t = Instant::now();
        let mut picker = ratatui_image::picker::Picker::halfblocks();
        picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
        let mut sim = Sim::demo();
        let users = sim.users();
        sim.run_line(&users[1], "/gym log push image:bench.png");
        let mut app = crate::app::App::new(
            Box::new(sim),
            Images::new(picker),
            1.0,
            true,
            Bot::default(),
        );
        let (w, h) = (80u16, 15u16);
        let pages = app.capture_pages(w, h, t);
        let body_bottom = 2 + (h - 6);
        assert!(
            pages
                .iter()
                .any(|capture| capture.images.iter().any(|img| {
                    img.cols > 10 && (img.skip_rows > 0 || img.rows < img.full_rows)
                })),
            "expected a photo crossing the viewport edge"
        );
        for capture in &pages {
            assert!(
                capture.images.iter().all(|img| {
                    img.row >= 2
                        && img.row + i32::from(img.rows) <= i32::from(body_bottom)
                        && u16::from(img.col) + img.cols <= w
                }),
                "every image slice stays inside the feed viewport"
            );
            let png = render(capture);
            for (col, row) in [(18u16, 0u16), (30, h - 2)] {
                let cell = &capture.cells[usize::from(row) * usize::from(w) + usize::from(col)];
                let px = png
                    .get_pixel(u32::from(col) * CELL_W + 5, u32::from(row) * CELL_H + 10)
                    .0;
                assert_eq!(px, cell.bg, "image painted over row {row} col {col}");
            }
        }
    }
}

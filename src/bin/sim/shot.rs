use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, LazyLock};

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, DynamicImage, Frame, ImageFormat, RgbImage, RgbaImage};
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree, fontdb};
use twemoji_assets::svg::SvgTwemojiAsset;
use unicode_width::UnicodeWidthStr;

use crate::app::ImageSlice;
use crate::media;
use crate::palette;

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

/// Twemoji for a two-cell emoji; one-cell symbols (`©`, `™`) stay font text like in the terminal.
fn emoji_cell(cell: &ShotCell) -> Option<&'static SvgTwemojiAsset> {
    cell.wide.then(|| emoji_asset(&cell.symbol)).flatten()
}

const MONO: &[u8] = include_bytes!("fonts/DejaVuSansMono.ttf");
const MONO_BOLD: &[u8] = include_bytes!("fonts/DejaVuSansMono-Bold.ttf");
const MONO_OBLIQUE: &[u8] = include_bytes!("fonts/DejaVuSansMono-Oblique.ttf");
const MONO_BOLD_OBLIQUE: &[u8] = include_bytes!("fonts/DejaVuSansMono-BoldOblique.ttf");

/// The bundled DejaVu Sans Mono faces, loaded once for every render.
static FONTS: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = fontdb::Database::new();
    for face in [MONO, MONO_BOLD, MONO_OBLIQUE, MONO_BOLD_OBLIQUE] {
        fonts.load_font_source(fontdb::Source::Binary(Arc::new(face)));
    }
    fonts.set_sans_serif_family("DejaVu Sans Mono");
    Arc::new(fonts)
});

/// Text modifiers the image taker draws; others (dim, blink, …) are ignored.
const DRAWN: Modifier = Modifier::BOLD
    .union(Modifier::ITALIC)
    .union(Modifier::UNDERLINED)
    .union(Modifier::CROSSED_OUT);
/// Encoder speed for NeuQuant palette quantization (1 = best, 30 = fastest).
const GIF_SPEED: i32 = 10;

pub const CELL_W: u32 = 10;
pub const CELL_H: u32 = 20;
const FONT_SIZE: f64 = CELL_W as f64 * 2048.0 / 1233.0;
const BASELINE: u32 = 15;
/// Every emoji is drawn at this size, centered in its two-cell box on the text row.
const EMOJI_PX: u32 = 18;
const EMOJI_BOX_W: u32 = 2 * CELL_W;
/// Strikethrough sits at the middle of lowercase letters (DejaVu x-height ≈ 0.55 em).
const STRIKE_ABOVE_BASELINE: u32 = 5;

#[derive(Debug, Clone, PartialEq)]
pub struct ShotCell {
    pub symbol: String,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    /// Only the [`DRAWN`] modifiers.
    pub modifier: Modifier,
    pub wide: bool,
}

/// An image placed by `app::place_image`, already clipped to the feed viewport.
#[derive(Clone)]
pub struct ShotImage {
    pub slice: ImageSlice,
    pub image: DynamicImage,
}

/// A prompt button chip from `layout::ButtonPlacement`, clipped by `app::place_image`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotButton {
    pub col: u16,
    pub row: u16,
    pub cols: u16,
    pub color: [u8; 3],
    pub label: String,
}

/// Everything `App::draw` placed over the cells for this frame.
#[derive(Default)]
pub struct Placed {
    pub images: Vec<ShotImage>,
    pub buttons: Vec<ShotButton>,
}

impl Placed {
    /// Records `image` in `slice` (images that failed to decode have nothing to draw).
    pub fn image(&mut self, slice: ImageSlice, image: Option<&DynamicImage>) {
        if let Some(image) = image {
            self.images.push(ShotImage {
                slice,
                image: image.clone(),
            });
        }
    }
}

pub struct Capture {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<ShotCell>,
    pub images: Vec<ShotImage>,
    pub buttons: Vec<ShotButton>,
}

impl Capture {
    pub fn from_buffer(buffer: &Buffer, placed: Placed) -> Self {
        let area = buffer.area;
        let mut cells = Vec::with_capacity(usize::from(area.width) * usize::from(area.height));
        for y in 0..area.height {
            // Cells under a wide symbol: `Buffer::diff` never sends them, so the terminal shows
            // the wide symbol's background across its whole width.
            let mut covered = (0, palette::BG_RGB);
            for x in 0..area.width {
                let cell = &buffer[(x, y)];
                let style = cell.style();
                let symbol = cell.symbol().to_string();
                let width = symbol.width();
                let mut bg = palette::rgb_or(style.bg.unwrap_or(Color::Reset), palette::BG_RGB);
                if covered.0 > 0 {
                    covered.0 -= 1;
                    bg = covered.1;
                }
                if width > 1 {
                    covered = (width - 1, bg);
                }
                cells.push(ShotCell {
                    wide: width > 1,
                    symbol,
                    fg: palette::rgb_or(style.fg.unwrap_or(Color::Reset), palette::TEXT_RGB),
                    bg,
                    modifier: style.add_modifier & DRAWN,
                });
            }
        }
        Self {
            cols: area.width,
            rows: area.height,
            cells,
            images: placed.images,
            buttons: placed.buttons,
        }
    }

    fn cell(&self, x: u16, y: u16) -> &ShotCell {
        &self.cells[usize::from(y) * usize::from(self.cols) + usize::from(x)]
    }

    fn under_button(&self, x: u16, y: u16) -> bool {
        self.buttons
            .iter()
            .any(|b| b.row == y && (b.col..b.col + b.cols).contains(&x))
    }
}

fn hex(color: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2])
}

/// Block elements as terminals draw them: a solid part of the cell (x, y, w, h), not a font glyph.
fn block_rect(symbol: &str) -> Option<(u32, u32, u32, u32)> {
    let mut chars = symbol.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let eighths = |n: u32, dim: u32| (n * dim / 8).max(1);
    let (w, h) = (CELL_W, CELL_H);
    Some(match ch {
        '▀' => (0, 0, w, h / 2),
        '▔' => (0, 0, w, eighths(1, h)),
        '\u{2581}'..='\u{2588}' => {
            let rows = eighths(ch as u32 - 0x2580, h);
            (0, h - rows, w, rows)
        }
        '\u{2589}'..='\u{258f}' => (0, 0, eighths(0x2590 - ch as u32, w), h),
        '▐' => (w / 2, 0, w - w / 2, h),
        '▕' => (w - eighths(1, w), 0, eighths(1, w), h),
        _ => return None,
    })
}

pub fn render(capture: &Capture) -> RgbImage {
    let width = u32::from(capture.cols) * CELL_W;
    let height = u32::from(capture.rows) * CELL_H;
    let mut svg =
        format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">"##);
    for y in 0..capture.rows {
        let mut x = 0;
        while x < capture.cols {
            let bg = capture.cell(x, y).bg;
            let start = x;
            while x < capture.cols && capture.cell(x, y).bg == bg {
                x += 1;
            }
            svg.push_str(&format!(
                r##"<rect x="{}" y="{}" width="{}" height="{CELL_H}" fill="{}"/>"##,
                u32::from(start) * CELL_W,
                u32::from(y) * CELL_H,
                u32::from(x - start) * CELL_W,
                hex(bg)
            ));
        }
    }
    for button in &capture.buttons {
        let px = u32::from(button.col) * CELL_W;
        let py = u32::from(button.row) * CELL_H;
        let run_w = u32::from(button.cols) * CELL_W;
        let under = match button.col {
            0 => palette::BG_RGB,
            col => capture.cell(col - 1, button.row).bg,
        };
        svg.push_str(&format!(
            r##"<rect x="{px}" y="{py}" width="{run_w}" height="{CELL_H}" fill="{}"/><rect x="{px}" y="{py}" width="{run_w}" height="{CELL_H}" rx="6" ry="6" fill="{}"/>"##,
            hex(under),
            hex(button.color)
        ));
        svg.push_str(&format!(
            r##"<text x="{}" y="{}" text-anchor="middle" font-family="DejaVu Sans Mono" font-size="{FONT_SIZE:.2}" font-weight="bold" fill="#ffffff" xml:space="preserve">{}</text>"##,
            px + run_w / 2,
            py + BASELINE,
            gym_tracker_bot::images::escape_svg(&button.label)
        ));
    }
    let skip = |cell: &ShotCell, x: u16, y: u16| {
        cell.symbol.trim().is_empty() || cell.wide || capture.under_button(x, y)
    };
    for y in 0..capture.rows {
        let mut x = 0;
        while x < capture.cols {
            let cell = capture.cell(x, y);
            if skip(cell, x, y) {
                x += 1;
                continue;
            }
            if let Some((bx, by, bw, bh)) = block_rect(&cell.symbol) {
                svg.push_str(&format!(
                    r##"<rect x="{}" y="{}" width="{bw}" height="{bh}" fill="{}"/>"##,
                    u32::from(x) * CELL_W + bx,
                    u32::from(y) * CELL_H + by,
                    hex(cell.fg)
                ));
                x += 1;
                continue;
            }
            let (fg, modifier) = (cell.fg, cell.modifier);
            let start = x;
            let mut text = String::new();
            while x < capture.cols {
                let next = capture.cell(x, y);
                if skip(next, x, y)
                    || block_rect(&next.symbol).is_some()
                    || (next.fg, next.modifier) != (fg, modifier)
                {
                    break;
                }
                text.push_str(&next.symbol);
                x += 1;
            }
            let px = u32::from(start) * CELL_W;
            let py = u32::from(y) * CELL_H + BASELINE;
            let has = |m: Modifier| modifier.contains(m);
            let weight = if has(Modifier::BOLD) {
                "bold"
            } else {
                "normal"
            };
            let slant = if has(Modifier::ITALIC) {
                "italic"
            } else {
                "normal"
            };
            svg.push_str(&format!(
                r##"<text x="{px}" y="{py}" font-family="DejaVu Sans Mono" font-size="{FONT_SIZE:.2}" font-weight="{weight}" font-style="{slant}" fill="{}" xml:space="preserve">{}</text>"##,
                hex(fg),
                gym_tracker_bot::images::escape_svg(&text)
            ));
            let run_w = u32::from(x - start) * CELL_W;
            for (on, line_y) in [
                (has(Modifier::UNDERLINED), py + 2),
                (has(Modifier::CROSSED_OUT), py - STRIKE_ABOVE_BASELINE),
            ] {
                if on {
                    svg.push_str(&format!(
                        r##"<rect x="{px}" y="{line_y}" width="{run_w}" height="1" fill="{}"/>"##,
                        hex(fg)
                    ));
                }
            }
        }
    }
    svg.push_str("</svg>");
    let mut canvas = rasterize(&svg, width, height);
    draw_emoji(&mut canvas, capture);
    for placed in &capture.images {
        composite(&mut canvas, placed);
    }
    canvas
}

/// The whole Twemoji scaled to `EMOJI_PX` square, straight (non-premultiplied) alpha.
fn emoji_layer(svg: &str) -> RgbaImage {
    let tree = Tree::from_str(svg, &Options::default()).expect("Twemoji SVG should parse");
    let size = tree.size();
    let scale = EMOJI_PX as f32 / size.width().max(size.height());
    let mut pixmap = Pixmap::new(EMOJI_PX, EMOJI_PX).expect("emoji pixmap allocates");
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let pixels = pixmap.pixels();
    RgbaImage::from_fn(EMOJI_PX, EMOJI_PX, |x, y| {
        let px = pixels[(y * EMOJI_PX + x) as usize].demultiply();
        image::Rgba([px.red(), px.green(), px.blue(), px.alpha()])
    })
}

fn draw_emoji(canvas: &mut RgbImage, capture: &Capture) {
    let mut layers: HashMap<&str, RgbaImage> = HashMap::new();
    for y in 0..capture.rows {
        for x in 0..capture.cols {
            let cell = capture.cell(x, y);
            let Some(asset) = emoji_cell(cell) else {
                continue;
            };
            let layer = layers
                .entry(cell.symbol.as_str())
                .or_insert_with(|| emoji_layer(asset));
            media::blend_over(
                canvas,
                layer,
                (u32::from(x) * CELL_W + (EMOJI_BOX_W - EMOJI_PX) / 2) as i32,
                (u32::from(y) * CELL_H + (CELL_H - EMOJI_PX) / 2) as i32,
                0,
                EMOJI_PX,
                EMOJI_PX,
            );
        }
    }
}

fn rasterize(svg: &str, width: u32, height: u32) -> RgbImage {
    let options = Options {
        fontdb: Arc::clone(&FONTS),
        ..Options::default()
    };
    let tree = Tree::from_str(svg, &options).expect("shot SVG should parse");
    let mut pixmap = Pixmap::new(width, height).expect("shot pixmap allocates");
    let [r, g, b] = palette::BG_RGB;
    pixmap.fill(resvg::tiny_skia::Color::from_rgba8(r, g, b, 255));
    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
    // The background is opaque, so premultiplied RGBA is plain RGB plus a 255 alpha.
    let rgb = pixmap
        .data()
        .chunks_exact(4)
        .flat_map(|px| [px[0], px[1], px[2]])
        .collect();
    RgbImage::from_raw(width, height, rgb).expect("pixmap size matches")
}

fn composite(canvas: &mut RgbImage, placed: &ShotImage) {
    let slice = placed.slice;
    let (fw, fh) = (
        u32::from(slice.full_cols) * CELL_W,
        u32::from(slice.full_rows) * CELL_H,
    );
    let layer = media::fit_in_box(&placed.image, fw, fh);
    media::blend_over(
        canvas,
        &layer,
        i32::from(slice.col) * CELL_W as i32,
        i32::from(slice.row) * CELL_H as i32,
        u32::from(slice.skip_rows) * CELL_H,
        u32::from(slice.cols) * CELL_W,
        u32::from(slice.rows) * CELL_H,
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

/// An animated scroll-through; each frame gets its own 256-colour palette from the encoder.
pub fn gif(captures: &[Capture]) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut bytes, GIF_SPEED);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for capture in captures {
            let rgba = DynamicImage::ImageRgb8(render(capture)).to_rgba8();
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
    use crate::layout::{ADD_REACTION_EMOJI as ADD_REACTION, COMMAND_ICON};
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
        let capture = Capture::from_buffer(&buffer, Placed::default());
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
            Placed {
                images: vec![ShotImage {
                    slice: ImageSlice {
                        col: 4,
                        row: 2,
                        cols: 4,
                        rows: 2,
                        full_cols: 4,
                        full_rows: 2,
                        skip_rows: 0,
                    },
                    image: solid,
                }],
                buttons: Vec::new(),
            },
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
        assert!(
            capture
                .images
                .iter()
                .any(|i| i.slice.col == 8 && i.slice.cols > 10)
        );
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
        let capture = Capture::from_buffer(&buffer, Placed::default());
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
    fn italic_uses_the_oblique_face_and_strike_crosses_the_run() {
        let white = Color::Rgb(255, 255, 255);
        let row = |modifier: Modifier| {
            let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 3, 1));
            let style = Style::default().fg(white).bg(Color::Rgb(0, 0, 0));
            buffer.set_string(0, 0, "lll", style.add_modifier(modifier));
            render(&Capture::from_buffer(&buffer, Placed::default()))
        };
        // Ink-weighted mean x of the upper and lower parts of the first `l` (DejaVu keeps `|` upright).
        let slant = |image: &RgbImage| {
            let mean = |ys: std::ops::Range<u32>| {
                let (mut sum, mut weight) = (0.0, 0.0);
                for y in ys {
                    for x in 0..CELL_W {
                        let ink = f32::from(image.get_pixel(x, y).0[0]);
                        sum += x as f32 * ink;
                        weight += ink;
                    }
                }
                assert!(weight > 0.0, "the bar is drawn");
                sum / weight
            };
            mean(2..7) - mean(10..15)
        };
        let (regular, italic) = (row(Modifier::empty()), row(Modifier::ITALIC));
        assert!(
            slant(&italic) - slant(&regular) > 1.0,
            "italic `l` leans right of the upright one"
        );
        let bold_italic = row(Modifier::ITALIC | Modifier::BOLD);
        let ink = |image: &RgbImage| image.pixels().map(|p| u32::from(p.0[0])).sum::<u32>();
        assert!(
            slant(&bold_italic) - slant(&regular) > 1.0,
            "bold italic leans too"
        );
        assert!(
            ink(&bold_italic) > ink(&italic) * 11 / 10,
            "bold italic is heavier"
        );
        let struck = row(Modifier::CROSSED_OUT);
        let strike_y = BASELINE - STRIKE_ABOVE_BASELINE;
        assert!((0..3 * CELL_W).all(|x| struck.get_pixel(x, strike_y).0 == [255, 255, 255]));
        assert!(!(0..3 * CELL_W).all(|x| regular.get_pixel(x, strike_y).0 == [255, 255, 255]));
    }

    /// Pixels that differ from the same capture rendered with every symbol blanked.
    fn drawn(capture: &Capture) -> Vec<(u32, u32)> {
        let blank = Capture {
            cells: capture
                .cells
                .iter()
                .map(|cell| ShotCell {
                    symbol: " ".into(),
                    wide: false,
                    ..cell.clone()
                })
                .collect(),
            images: Vec::new(),
            buttons: Vec::new(),
            ..*capture
        };
        let (with, without) = (render(capture), render(&blank));
        with.enumerate_pixels()
            .filter(|(x, y, px)| without.get_pixel(*x, *y) != *px)
            .map(|(x, y, _)| (x, y))
            .collect()
    }

    fn bounds(pixels: &[(u32, u32)]) -> (u32, u32, u32, u32) {
        let xs = pixels.iter().map(|p| p.0);
        let ys = pixels.iter().map(|p| p.1);
        (
            xs.clone().min().unwrap(),
            ys.clone().min().unwrap(),
            xs.max().unwrap() + 1,
            ys.max().unwrap() + 1,
        )
    }

    #[test]
    fn emoji_fill_their_two_cell_box_centered_on_the_row_at_one_size() {
        let emoji_at = |symbol: &str, x: u16, y: u16| {
            let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 8, 4));
            buffer.set_string(x, y, symbol, Style::default().bg(palette::BG));
            let capture = Capture::from_buffer(&buffer, Placed::default());
            assert!(capture.cell(x, y).wide, "{symbol} takes two cells");
            let pixels = drawn(&capture);
            let (x0, y0) = (u32::from(x) * CELL_W, u32::from(y) * CELL_H);
            for &(px, py) in &pixels {
                assert!(
                    (x0..x0 + 2 * CELL_W).contains(&px) && (y0..y0 + CELL_H).contains(&py),
                    "{symbol} pixel {px},{py} leaves its box at cell {x},{y}"
                );
            }
            let (left, top, right, bottom) = bounds(&pixels);
            let image = render(&capture);
            (
                (
                    left - x0,
                    top - y0,
                    x0 + 2 * CELL_W - right,
                    y0 + CELL_H - bottom,
                ),
                image,
            )
        };
        // 🙂 is a full circle, so its box must show the whole face: all margins even, corners empty.
        let (margins, image) = emoji_at(ADD_REACTION, 2, 1);
        let (left, top, right, bottom) = margins;
        assert!(
            left.abs_diff(right) <= 1,
            "centered across both cells {margins:?}"
        );
        assert!(
            top.abs_diff(bottom) <= 1,
            "centered on the text row {margins:?}"
        );
        assert!(
            2 * CELL_W - left - right >= 2 * CELL_W - 4,
            "covers both cells {margins:?}"
        );
        let (x0, y0) = (2 * CELL_W + left, CELL_H + top);
        let (x1, y1) = (2 * CELL_W - right + 2 * CELL_W - 1, 2 * CELL_H - bottom - 1);
        for (cx, cy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
            assert_eq!(
                image.get_pixel(cx, cy).0,
                palette::BG_RGB,
                "circle corner {cx},{cy} must be empty, not a clipped face"
            );
        }
        let [r, g, b] = image.get_pixel((x0 + x1) / 2, y0 + 3).0;
        assert!(
            r > 200 && g > 150 && b < 120,
            "yellow face at the top center"
        );
        assert_eq!(emoji_at(ADD_REACTION, 5, 2).0, margins, "same box anywhere");
        for (symbol, x, y) in [("💪", 0, 0), ("🔥", 6, 3)] {
            let (other, _) = emoji_at(symbol, x, y);
            assert!(
                other.0 + 1 >= left
                    && other.1 + 1 >= top
                    && other.2 + 1 >= right
                    && other.3 + 1 >= bottom,
                "{symbol} stays in the shared emoji square: {other:?} vs {margins:?}"
            );
            assert!(
                2 * CELL_W - other.0 - other.2 > CELL_W,
                "{symbol} spans both cells: {other:?}"
            );
        }
    }

    #[test]
    fn block_elements_fill_their_cell_like_a_terminal() {
        let red = [255, 0, 0];
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 4, 1));
        buffer.set_string(
            0,
            0,
            "▁▔▏▕",
            Style::default().fg(Color::Rgb(255, 0, 0)).bg(palette::BG),
        );
        let image = render(&Capture::from_buffer(&buffer, Placed::default()));
        let filled = |cell: u32, x: u32, y: u32| image.get_pixel(cell * CELL_W + x, y).0 == red;
        let thick = CELL_H / 8;
        for x in 0..CELL_W {
            for y in 0..CELL_H {
                assert_eq!(filled(0, x, y), y >= CELL_H - thick, "▁ at {x},{y}");
                assert_eq!(filled(1, x, y), y < thick, "▔ at {x},{y}");
                assert_eq!(filled(2, x, y), x == 0, "▏ at {x},{y}");
                assert_eq!(filled(3, x, y), x == CELL_W - 1, "▕ at {x},{y}");
            }
        }
    }

    #[test]
    fn reaction_pills_render_as_closed_boxes() {
        let t = Instant::now();
        let mut sim = Sim::demo();
        let users = sim.users();
        sim.run_line(&users[1], "/gym log push");
        let mut picker = ratatui_image::picker::Picker::halfblocks();
        picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
        let mut app = crate::app::App::new(
            Box::new(sim),
            Images::new(picker),
            1.0,
            true,
            Bot::default(),
        );
        let capture = app.capture(100, 30, t);
        let image = render(&capture);
        let (y, x) = (0..capture.rows)
            .flat_map(|y| (0..capture.cols).map(move |x| (y, x)))
            .find(|&(y, x)| capture.cell(x, y).symbol == "▏")
            .expect("a reaction pill");
        let border = capture.cell(x, y).fg;
        let end = (x..capture.cols)
            .find(|&cx| capture.cell(cx, y).symbol == "▕")
            .expect("pill closes");
        let (left, right) = (u32::from(x) * CELL_W, u32::from(end + 1) * CELL_W - 1);
        let (top, bottom) = (u32::from(y) * CELL_H - 1, u32::from(y + 1) * CELL_H);
        for px in left..=right {
            assert_eq!(image.get_pixel(px, top).0, border, "top edge at {px}");
            assert_eq!(image.get_pixel(px, bottom).0, border, "bottom edge at {px}");
        }
        for py in top..=bottom {
            assert_eq!(image.get_pixel(left, py).0, border, "left edge at {py}");
            assert_eq!(image.get_pixel(right, py).0, border, "right edge at {py}");
        }
        let fill = palette::rgb(palette::PILL_BG);
        for cx in x + 1..end {
            let px = image.get_pixel(u32::from(cx) * CELL_W + CELL_W / 2, u32::from(y) * CELL_H);
            assert_eq!(
                px.0, fill,
                "pill fill behind cell {cx}, emoji cells included"
            );
        }
        assert_eq!(
            image.get_pixel(left - 1, top - 3).0,
            capture.cell(x - 1, y - 1).bg,
            "nothing outside the pill"
        );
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
    fn image_taker_draws_prompt_buttons_from_layout_placements_only() {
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
        assert_eq!(
            capture
                .buttons
                .iter()
                .map(|button| (button.label.as_str(), button.color))
                .collect::<Vec<_>>(),
            [
                ("Post Vote", button_colors[0]),
                ("Cancel", button_colors[1]),
                ("2 weeks", button_colors[2]),
            ]
        );
        let image = render(&capture);
        for button in &capture.buttons {
            for x in button.col..button.col + button.cols {
                assert_eq!(
                    capture.cell(x, button.row).bg,
                    button.color,
                    "chip on its cells"
                );
            }
            let (x0, y0) = (
                u32::from(button.col) * CELL_W,
                u32::from(button.row) * CELL_H,
            );
            let run_w = u32::from(button.cols) * CELL_W;
            for (cx, cy) in [
                (x0, y0),
                (x0 + run_w - 1, y0),
                (x0, y0 + CELL_H - 1),
                (x0 + run_w - 1, y0 + CELL_H - 1),
            ] {
                assert_eq!(image.get_pixel(cx, cy).0, palette::BG_RGB, "rounded corner");
            }
            assert_eq!(image.get_pixel(x0 + 2, y0 + 10).0, button.color);
            let white: Vec<u32> = (x0..x0 + run_w)
                .filter(|&x| {
                    (y0..y0 + CELL_H).any(|y| {
                        let p = image.get_pixel(x, y).0;
                        p[0] > 230 && p[1] > 230 && p[2] > 230
                    })
                })
                .collect();
            let (first, last) = (white[0], *white.last().unwrap());
            assert!(
                (first - x0).abs_diff(x0 + run_w - 1 - last) <= CELL_W,
                "{} label centered in its chip",
                button.label
            );
        }

        // Cells that merely share a button colour are not chips: no placement, no rounding.
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 6, 1));
        buffer.set_string(
            1,
            0,
            "Post",
            Style::default()
                .fg(palette::WHITE)
                .bg(palette::BUTTON_PRIMARY),
        );
        let plain = render(&Capture::from_buffer(&buffer, Placed::default()));
        assert_eq!(
            plain.get_pixel(CELL_W, 0).0,
            button_colors[0],
            "square cell, no chip"
        );

        let mut other = app_with(events, vec!["Jess".into(), "Adam".into()]);
        let other_capture = other.capture(120, 30, t);
        assert!(other_capture.buttons.is_empty());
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
        assert!(
            glyph_renders(COMMAND_ICON),
            "command icon is a DejaVu Sans Mono glyph"
        );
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
                if glyph_renders(symbol) || emoji_cell(cell).is_some() {
                    continue;
                }
                panic!(
                    "missing glyph {symbol:?} at {x},{y}: not in DejaVu Sans Mono or twemoji-assets"
                );
            }
        }
    }

    #[test]
    fn image_taker_has_no_missing_glyphs_and_draws_emoji() {
        let t = Instant::now();
        let at = crate::fixture::now();
        let content = "💪 📷 🚩 ✅ ❌ 🗑️ 🏖️ 🏁 🔥 🎯 🪪 🪦 📈 🏆 📊 👇 🙂 📎";
        let events = vec![
            Event::Clock(at),
            Event::Command {
                user: "Adam".into(),
                line: "/gym log push".into(),
                deferred: None,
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
            capture.cells.iter().any(|cell| cell.symbol == COMMAND_ICON),
            "command icon cell missing"
        );
        let image = render(&capture);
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
                if emoji_cell(cell).is_none() {
                    continue;
                }
                let width = 2 * CELL_W;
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
            pages.iter().any(|capture| capture.images.iter().any(|img| {
                img.slice.cols > 10
                    && (img.slice.skip_rows > 0 || img.slice.rows < img.slice.full_rows)
            })),
            "expected a photo crossing the viewport edge"
        );
        for capture in &pages {
            assert!(
                capture.images.iter().all(|img| {
                    img.slice.row >= 2
                        && img.slice.row + img.slice.rows <= body_bottom
                        && img.slice.col + img.slice.cols <= w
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

    #[test]
    fn gif_frames_keep_the_screen_colours() {
        use gym_tracker_bot::core::respond::{Button, ButtonStyle};
        use image::AnimationDecoder;
        use image::codecs::gif::GifDecoder;

        let at = crate::fixture::now();
        let events = vec![
            Event::Clock(at),
            crate::fixture::prompt_event(
                1,
                "Adam",
                "Pick one?",
                vec![
                    Button {
                        id: "primary",
                        label: "Post Vote".into(),
                        style: ButtonStyle::Primary,
                    },
                    Button {
                        id: "secondary",
                        label: "Cancel".into(),
                        style: ButtonStyle::Secondary,
                    },
                    Button {
                        id: "success",
                        label: "2 weeks".into(),
                        style: ButtonStyle::Success,
                    },
                ],
            ),
            Event::Post {
                id: 1,
                author: Author::Bot,
                post: Post {
                    content: "hello <@1>".into(),
                    files: Vec::new(),
                    react_with: vec!["🔥".into()],
                },
            },
        ];
        struct ColourDriver {
            events: Vec<Event>,
            at: chrono::DateTime<chrono::Utc>,
        }
        impl Driver for ColourDriver {
            fn users(&self) -> Vec<String> {
                vec!["Adam".into()]
            }
            fn now(&self) -> chrono::DateTime<chrono::Utc> {
                self.at
            }
            fn history(&self) -> &[Event] {
                &self.events
            }
            fn mention(&self, id: u64) -> Option<String> {
                (id == 1).then(|| "Adam".into())
            }
            fn run_line(&mut self, _: &str, _: &str) -> Vec<Event> {
                Vec::new()
            }
        }
        let mut picker = ratatui_image::picker::Picker::halfblocks();
        picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
        let mut app = crate::app::App::new(
            Box::new(ColourDriver { events, at }),
            Images::new(picker),
            1.0,
            true,
            Bot::default(),
        );
        let capture = app.capture(100, 40, Instant::now());
        let rendered = render(&capture);
        let bytes = gif(std::slice::from_ref(&capture));
        let frames = GifDecoder::new(Cursor::new(&bytes))
            .unwrap()
            .into_frames()
            .collect_frames()
            .unwrap();
        assert_eq!(frames.len(), 1);
        let decoded = frames[0].clone().into_buffer();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (rendered.width(), rendered.height())
        );
        let tolerance = 4u8;
        for (name, color) in [
            ("INPUT_BG", palette::INPUT_BG),
            ("PILL_BG", palette::PILL_BG),
            ("MENTION_BG", palette::MENTION_BG),
            ("BUTTON_PRIMARY", palette::BUTTON_PRIMARY),
            ("BUTTON_SECONDARY", palette::BUTTON_SECONDARY),
            ("BUTTON_SUCCESS", palette::BUTTON_SUCCESS),
            ("HIGHLIGHT_BG", palette::HIGHLIGHT_BG),
            ("HIGHLIGHT_BAR", palette::HIGHLIGHT_BAR),
        ] {
            let rgb = palette::rgb(color);
            let mut samples = 0usize;
            let mut worst = 0u8;
            for (x, y, px) in rendered.enumerate_pixels() {
                if px.0 != rgb {
                    continue;
                }
                samples += 1;
                let got = decoded.get_pixel(x, y).0;
                for (i, &want) in rgb.iter().enumerate() {
                    worst = worst.max(got[i].abs_diff(want));
                }
            }
            assert!(samples > 0, "{name} never rendered");
            assert!(
                worst <= tolerance,
                "{name}: GIF drifted by {worst} on {samples} pixels"
            );
        }
    }
}

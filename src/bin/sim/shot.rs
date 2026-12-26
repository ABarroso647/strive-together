use std::io::Cursor;
use std::sync::Arc;

use image::codecs::gif::{GifEncoder, Repeat};
use image::imageops::FilterType;
use image::{Delay, DynamicImage, Frame, ImageFormat, Rgb, RgbImage, RgbaImage};
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree, fontdb::Source};
use unicode_width::UnicodeWidthStr;

use crate::palette;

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

#[derive(Clone)]
pub struct ShotImage {
    pub col: u16,
    pub row: i32,
    pub cols: u16,
    pub rows: u16,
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
    for y in 0..capture.rows {
        let mut x = 0;
        while x < capture.cols {
            let cell = capture.cell(x, y);
            if cell.symbol.trim().is_empty() || cell.wide {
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
    for placed in &capture.images {
        composite(&mut canvas, placed);
    }
    canvas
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
    let (sw, sh) = (placed.image.width().max(1), placed.image.height().max(1));
    let (cw, ch) = (
        u32::from(placed.cols) * CELL_W,
        u32::from(placed.rows) * CELL_H,
    );
    let scale = (cw as f64 / sw as f64).min(ch as f64 / sh as f64);
    let dw = ((sw as f64 * scale).round() as u32).clamp(1, cw.max(1));
    let dh = ((sh as f64 * scale).round() as u32).clamp(1, ch.max(1));
    let resized = placed
        .image
        .resize_exact(dw, dh, FilterType::Triangle)
        .to_rgba8();
    let mut layer = RgbImage::from_pixel(cw.max(1), ch.max(1), Rgb(palette::BG_RGB));
    let ox = (cw.saturating_sub(dw)) / 2;
    let oy = (ch.saturating_sub(dh)) / 2;
    for (x, y, px) in resized.enumerate_pixels() {
        let bg = palette::BG_RGB;
        let a = f32::from(px[3]) / 255.0;
        let mut out = bg;
        for i in 0..3 {
            out[i] = (f32::from(bg[i]) * (1.0 - a) + f32::from(px[i]) * a).round() as u8;
        }
        if ox + x < cw && oy + y < ch {
            layer.put_pixel(ox + x, oy + y, Rgb(out));
        }
    }
    let dest_x = i32::from(placed.col) * CELL_W as i32;
    let dest_y = placed.row * CELL_H as i32;
    for y in 0..layer.height() {
        let ty = dest_y + y as i32;
        if ty < 0 || ty >= canvas.height() as i32 {
            continue;
        }
        for x in 0..layer.width() {
            let tx = dest_x + x as i32;
            if tx < 0 || tx >= canvas.width() as i32 {
                continue;
            }
            canvas.put_pixel(tx as u32, ty as u32, *layer.get_pixel(x, y));
        }
    }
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
    use gym_tracker_bot::sim::{Driver, Sim};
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
}

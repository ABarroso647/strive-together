// Image generation modules - one per tracker type
pub mod gym;

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree, fontdb::Source};
use std::sync::Arc;

const FONT_SANS: &[u8] = include_bytes!("fonts/DejaVuSans.ttf");
const FONT_SANS_BOLD: &[u8] = include_bytes!("fonts/DejaVuSans-Bold.ttf");

/// SVG parse options with the bundled DejaVu Sans fonts every generated image uses.
pub fn svg_options() -> Options<'static> {
    let mut options = Options::default();
    let fontdb = options.fontdb_mut();
    fontdb.load_font_source(Source::Binary(Arc::new(FONT_SANS)));
    fontdb.load_font_source(Source::Binary(Arc::new(FONT_SANS_BOLD)));
    fontdb.set_sans_serif_family("DejaVu Sans");
    options
}

/// Render an SVG string to PNG bytes (shared utility)
pub fn render_svg_to_png(
    svg: &str,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    let tree = Tree::from_str(svg, &svg_options())?;

    // Create pixmap
    let mut pixmap = Pixmap::new(width, height).ok_or("Failed to create pixmap")?;

    // Fill with background color (dark theme)
    pixmap.fill(resvg::tiny_skia::Color::from_rgba8(47, 49, 54, 255));

    // Render
    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());

    // Encode to PNG
    let png_data = pixmap.encode_png()?;
    Ok(png_data)
}

/// Escape text for SVG (handle special characters) - shared utility
pub fn escape_svg(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_text_with_bundled_fonts_deterministically() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="220" height="64"><text x="10" y="42" font-family="DejaVu Sans" font-size="28" font-weight="bold" fill="#ffffff">Gym Wrapped</text></svg>"##;
        let png = render_svg_to_png(svg, 220, 64).unwrap();
        assert_eq!(png, render_svg_to_png(svg, 220, 64).unwrap());
        let drawn = Pixmap::decode_png(&png)
            .unwrap()
            .pixels()
            .iter()
            .filter(|p| (p.red(), p.green(), p.blue()) != (47, 49, 54))
            .count();
        assert!(drawn > 100);
    }
}

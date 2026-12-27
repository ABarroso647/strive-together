use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use gym_tracker_bot::images::{escape_svg, render_svg_to_png};

static CACHE: LazyLock<Mutex<HashMap<(String, [u8; 3]), Vec<u8>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// A square avatar image: initials on the avatar color, masked to a circle by `media::decode_avatar`.
pub fn png(initials: &str, color: [u8; 3]) -> Vec<u8> {
    let key = (initials.to_string(), color);
    if let Some(bytes) = CACHE.lock().unwrap().get(&key) {
        return bytes.clone();
    }
    let [r, g, b] = color;
    let text: String = initials.chars().take(2).collect();
    let (size, baseline) = if text.chars().count() > 1 {
        (54, 83)
    } else {
        (76, 91)
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="128" height="128"><rect width="128" height="128" fill="#{r:02x}{g:02x}{b:02x}"/><text x="64" y="{baseline}" text-anchor="middle" font-family="DejaVu Sans" font-weight="bold" font-size="{size}" fill="#ffffff">{}</text></svg>"##,
        escape_svg(&text)
    );
    let bytes = render_svg_to_png(&svg, 128, 128).expect("avatar SVG should rasterize");
    CACHE.lock().unwrap().insert(key, bytes.clone());
    bytes
}

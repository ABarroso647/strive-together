use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

/// Twemoji asset key and app-command icon for characters the rasterizer draws as images.
pub fn key(ch: char) -> Option<&'static str> {
    match ch {
        '💪' => Some("1f4aa"),
        '📷' => Some("1f4f7"),
        '🚩' => Some("1f6a9"),
        '✅' => Some("2705"),
        '❌' => Some("274c"),
        '🗑' => Some("1f5d1"),
        '🏖' => Some("1f3d6"),
        '🏁' => Some("1f3c1"),
        '🔥' => Some("1f525"),
        '🎯' => Some("1f3af"),
        '🪪' => Some("1faaa"),
        '🪦' => Some("1faa6"),
        '📈' => Some("1f4c8"),
        '🏆' => Some("1f3c6"),
        '📊' => Some("1f4ca"),
        '👇' => Some("1f447"),
        '🙂' => Some("1f642"),
        '📎' => Some("1f4ce"),
        '⌗' => Some("command"),
        _ => None,
    }
}

pub fn columns(key: &str) -> u16 {
    if key == "command" { 2 } else { 2 }
}

fn svg(key: &str) -> Option<&'static str> {
    Some(match key {
        "1f4aa" => include_str!("emoji/1f4aa.svg"),
        "1f4f7" => include_str!("emoji/1f4f7.svg"),
        "1f6a9" => include_str!("emoji/1f6a9.svg"),
        "2705" => include_str!("emoji/2705.svg"),
        "274c" => include_str!("emoji/274c.svg"),
        "1f5d1" => include_str!("emoji/1f5d1.svg"),
        "1f3d6" => include_str!("emoji/1f3d6.svg"),
        "1f3c1" => include_str!("emoji/1f3c1.svg"),
        "1f525" => include_str!("emoji/1f525.svg"),
        "1f3af" => include_str!("emoji/1f3af.svg"),
        "1faaa" => include_str!("emoji/1faaa.svg"),
        "1faa6" => include_str!("emoji/1faa6.svg"),
        "1f4c8" => include_str!("emoji/1f4c8.svg"),
        "1f3c6" => include_str!("emoji/1f3c6.svg"),
        "1f4ca" => include_str!("emoji/1f4ca.svg"),
        "1f447" => include_str!("emoji/1f447.svg"),
        "1f642" => include_str!("emoji/1f642.svg"),
        "1f4ce" => include_str!("emoji/1f4ce.svg"),
        "command" => {
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/><rect x="9" y="2.5" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/><rect x="2.5" y="9" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/><rect x="9" y="9" width="4.5" height="4.5" rx="1.2" fill="#546ceb"/></svg>"##
        }
        _ => return None,
    })
}

/// Render a key to a transparent PNG, cached per key.
pub fn png(key: &str) -> Option<Vec<u8>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Vec<u8>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache.lock().unwrap().get(key) {
        return hit.clone();
    }
    let rendered = render(key);
    cache
        .lock()
        .unwrap()
        .insert(key.to_string(), rendered.clone());
    rendered
}

fn render(key: &str) -> Option<Vec<u8>> {
    let options = Options::default();
    let tree = Tree::from_str(svg(key)?, &options).ok()?;
    let mut pixmap = Pixmap::new(128, 128)?;
    resvg::render(&tree, Transform::default(), &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_keyed_emoji_has_an_asset_and_renders() {
        for ch in [
            '💪', '📷', '🚩', '✅', '❌', '🗑', '🏖', '🏁', '🔥', '🎯', '🪪', '🪦', '📈', '🏆', '📊',
            '👇', '🙂', '📎', '⌗',
        ] {
            let key = key(ch).unwrap();
            let png = png(key).unwrap_or_else(|| panic!("{ch} {key}"));
            let img = image::load_from_memory(&png).unwrap().to_rgba8();
            assert_eq!((img.width(), img.height()), (128, 128));
            assert!(img.pixels().any(|p| p[3] > 0), "{ch}: empty render");
        }
    }
}

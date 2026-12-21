use std::sync::LazyLock;

use dicebear_core::{Avatar, Style};
use petname::{Generator, Petnames};
use rand::SeedableRng;
use rand::rngs::StdRng;
use serde_json::json;

pub(super) const USER_ID_BASE: u64 = 200_000_000_000_000_000;
const NAME_SEED: u64 = 0x5EED_2026 ^ 0x6e61_6d65;

pub(super) struct Persona {
    pub(super) goal: i32,
    pub(super) skill: f64,
    pub(super) loa_weeks: &'static [usize],
}

pub(super) const PEOPLE: [Persona; 7] = [
    Persona {
        goal: 4,
        skill: 0.80,
        loa_weeks: &[],
    },
    Persona {
        goal: 4,
        skill: 0.76,
        loa_weeks: &[],
    },
    Persona {
        goal: 3,
        skill: 0.72,
        loa_weeks: &[],
    },
    Persona {
        goal: 4,
        skill: 0.88,
        loa_weeks: &[8, 9, 10],
    },
    Persona {
        goal: 4,
        skill: 0.58,
        loa_weeks: &[12],
    },
    Persona {
        goal: 3,
        skill: 0.64,
        loa_weeks: &[],
    },
    Persona {
        goal: 4,
        skill: 0.42,
        loa_weeks: &[],
    },
];

pub(super) fn user_id(slot: usize) -> u64 {
    USER_ID_BASE + slot as u64 + 1
}

static NOTIONISTS: LazyLock<Style> = LazyLock::new(|| {
    let definition = dicebear_styles::get("notionists").expect("notionists style is bundled");
    Style::from_str(definition).expect("notionists style should parse")
});

/// Renders the DiceBear Notionists avatar seeded by `seed` as a 128x128 PNG.
pub(super) fn avatar_png(seed: &str) -> Vec<u8> {
    let avatar =
        Avatar::new(&NOTIONISTS, json!({"seed": seed, "size": 128})).expect("avatar should render");
    crate::images::render_svg_to_png(avatar.to_svg(), 128, 128)
        .expect("avatar SVG should rasterize")
}

pub(super) fn demo_names() -> Vec<String> {
    let words = Petnames::default();
    let mut rng = StdRng::seed_from_u64(NAME_SEED);
    let mut names: Vec<String> = Vec::with_capacity(PEOPLE.len());
    while names.len() < PEOPLE.len() {
        let mut name = String::new();
        words.generate_into(&mut name, &mut rng, 2, "-");
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::tiny_skia::Pixmap;
    use std::collections::HashSet;

    #[test]
    fn demo_avatars_are_deterministic_distinct_and_from_dicebear() {
        let style = Style::from_str(dicebear_styles::NOTIONISTS).unwrap();
        let mut seen = HashSet::new();
        for name in demo_names() {
            let avatar = avatar_png(&name);
            assert_eq!(avatar, avatar_png(&name));

            let pixmap = Pixmap::decode_png(&avatar).expect("avatar should be a valid PNG");
            assert_eq!((pixmap.width(), pixmap.height()), (128, 128));
            assert!(seen.insert(avatar.clone()), "duplicate avatar for {name}");

            let from_crate = Avatar::new(&style, json!({"seed": name, "size": 128})).unwrap();
            assert_eq!(
                avatar,
                crate::images::render_svg_to_png(from_crate.to_svg(), 128, 128).unwrap(),
                "avatar for {name} should come from the DiceBear notionists style"
            );
            let other = Avatar::new(
                &style,
                json!({"seed": format!("{name}-other"), "size": 128}),
            )
            .unwrap();
            assert_ne!(from_crate.to_svg(), other.to_svg());
        }
    }
}

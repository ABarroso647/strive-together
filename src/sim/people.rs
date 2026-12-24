use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use dicebear_core::{Avatar, Style};
use petname::{Generator, Petnames};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use serde_json::json;

pub(super) const USER_ID_BASE: u64 = 200_000_000_000_000_000;
pub(super) const ACTIVITY_TYPES: [&str; 7] =
    ["push", "pull", "legs", "run", "upper", "hiit", "bike"];
const SEASON_WEEKS: usize = 17;

/// A generated demo member: identity, goals, workout habits and LOA schedule.
#[derive(Debug, Clone, PartialEq)]
pub struct Persona {
    user_id: u64,
    name: String,
    goal: i32,
    skill: f64,
    focus: &'static str,
    loa_weeks: Vec<usize>,
}

impl Persona {
    /// Stable Discord user id.
    pub fn user_id(&self) -> u64 {
        self.user_id
    }

    /// Petname shared with the avatar seed.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Weekly workout goal.
    pub fn goal(&self) -> i32 {
        self.goal
    }

    /// Chance of hitting the weekly goal in the seeded history.
    pub fn skill(&self) -> f64 {
        self.skill
    }

    /// Activity type logged most often.
    pub fn focus(&self) -> &'static str {
        self.focus
    }

    /// One-based season weeks covered by an approved LOA.
    pub fn loa_weeks(&self) -> &[usize] {
        &self.loa_weeks
    }

    /// 128x128 Notionists avatar seeded by the persona's petname.
    pub fn avatar_png(&self) -> Vec<u8> {
        avatar_png(&self.name)
    }
}

/// Deterministically generates `people_count` distinct personas from `seed`.
pub(super) fn generate_people(seed: u64, people_count: usize) -> Vec<Persona> {
    let words = Petnames::default();
    let mut name_rng = StdRng::seed_from_u64(seed ^ u64::from_be_bytes(*b"name    "));
    let mut seen = HashSet::with_capacity(people_count);
    let mut names = Vec::with_capacity(people_count);
    while names.len() < people_count {
        let mut name = String::new();
        words.generate_into(&mut name, &mut name_rng, 2, "-");
        if !name.is_empty() && seen.insert(name.clone()) {
            names.push(name);
        }
    }

    let mut rng = StdRng::seed_from_u64(seed ^ u64::from_be_bytes(*b"strive  "));
    names
        .into_iter()
        .enumerate()
        .map(|(index, name)| {
            let start = rng.random_range(2..=14);
            let len = rng.random_range(1..=3);
            let loa_weeks = if rng.random_bool(0.25) {
                (start..start + len)
                    .take_while(|week| *week <= SEASON_WEEKS)
                    .collect()
            } else {
                Vec::new()
            };
            Persona {
                user_id: USER_ID_BASE + index as u64 + 1,
                name,
                goal: rng.random_range(3..=5),
                skill: 0.40 + rng.random::<f64>() * 0.50,
                focus: ACTIVITY_TYPES[rng.random_range(0..ACTIVITY_TYPES.len())],
                loa_weeks,
            }
        })
        .collect()
}

static NOTIONISTS: LazyLock<Style> = LazyLock::new(|| {
    let definition = dicebear_styles::get("notionists").expect("notionists style is bundled");
    Style::from_str(definition).expect("notionists style should parse")
});

static AVATAR_CACHE: LazyLock<Mutex<HashMap<String, Vec<u8>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Renders the DiceBear Notionists avatar seeded by `seed` as a 128x128 PNG.
pub(super) fn avatar_png(seed: &str) -> Vec<u8> {
    if let Some(png) = AVATAR_CACHE.lock().unwrap().get(seed) {
        return png.clone();
    }
    let avatar =
        Avatar::new(&NOTIONISTS, json!({"seed": seed, "size": 128})).expect("avatar should render");
    let png = crate::images::render_svg_to_png(avatar.to_svg(), 128, 128)
        .expect("avatar SVG should rasterize");
    AVATAR_CACHE
        .lock()
        .unwrap()
        .insert(seed.to_string(), png.clone());
    png
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::tiny_skia::Pixmap;

    #[test]
    fn generated_people_and_avatars_are_valid_and_distinct() {
        for count in 1..=12 {
            let cast = generate_people(0x5EED_2026, count);
            assert_eq!(cast, generate_people(0x5EED_2026, count));
            let names: HashSet<&str> = cast.iter().map(|p| p.name()).collect();
            assert_eq!(names.len(), count);
            for p in &cast {
                assert!((3..=5).contains(&p.goal()) && (0.40..=0.90).contains(&p.skill()));
                assert!(
                    ACTIVITY_TYPES.contains(&p.focus())
                        && p.loa_weeks().iter().all(|w| (1..=SEASON_WEEKS).contains(w))
                );
            }
        }
        assert_ne!(generate_people(1, 5), generate_people(2, 5));

        let mut seen = HashSet::new();
        for persona in generate_people(0x5EED_2026, 7) {
            let avatar = persona.avatar_png();
            assert_eq!(avatar, persona.avatar_png());
            assert!(seen.insert(avatar.clone()), "duplicate avatar");
            let pixmap = Pixmap::decode_png(&avatar).expect("avatar should be a valid PNG");
            assert_eq!((pixmap.width(), pixmap.height()), (128, 128));
            let data = pixmap.data();
            let opaque = data.chunks_exact(4).filter(|p| p[3] > 0).count();
            let colors: HashSet<[u8; 4]> = data
                .chunks_exact(4)
                .map(|p| [p[0], p[1], p[2], p[3]])
                .collect();
            assert!(
                opaque > 1000 && colors.len() > 3,
                "avatar for {} looks blank",
                persona.name()
            );
        }
    }
}

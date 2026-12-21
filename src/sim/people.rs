use petname::{Generator, Petnames};
use rand::SeedableRng;
use rand::rngs::StdRng;

pub(super) const USER_ID_BASE: u64 = 200_000_000_000_000_000;
const NAME_SEED: u64 = 0x5EED_2026 ^ 0x6e61_6d65;

pub(super) struct Persona {
    pub(super) goal: i32,
    pub(super) skill: f64,
    pub(super) color: &'static str,
    pub(super) loa_weeks: &'static [usize],
}

pub(super) const PEOPLE: [Persona; 7] = [
    Persona {
        goal: 4,
        skill: 0.80,
        color: "#5865f2",
        loa_weeks: &[],
    },
    Persona {
        goal: 4,
        skill: 0.76,
        color: "#eb459e",
        loa_weeks: &[],
    },
    Persona {
        goal: 3,
        skill: 0.72,
        color: "#3ba55d",
        loa_weeks: &[],
    },
    Persona {
        goal: 4,
        skill: 0.88,
        color: "#d4a72c",
        loa_weeks: &[8, 9, 10],
    },
    Persona {
        goal: 4,
        skill: 0.58,
        color: "#ed4245",
        loa_weeks: &[12],
    },
    Persona {
        goal: 3,
        skill: 0.64,
        color: "#1abc9c",
        loa_weeks: &[],
    },
    Persona {
        goal: 4,
        skill: 0.42,
        color: "#e67e22",
        loa_weeks: &[],
    },
];

pub(super) fn user_id(slot: usize) -> u64 {
    USER_ID_BASE + slot as u64 + 1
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

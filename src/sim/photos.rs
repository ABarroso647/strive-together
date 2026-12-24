use std::collections::HashMap;
use std::sync::Mutex;

use image::{Rgb, RgbImage};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

use super::people::Persona;

const SIZE: u32 = 128;
const PALETTES: [[[u8; 3]; 4]; 6] = [
    [[26, 16, 48], [107, 37, 84], [224, 88, 62], [255, 205, 112]],
    [[10, 32, 28], [24, 78, 52], [94, 142, 70], [214, 233, 160]],
    [[7, 25, 56], [16, 78, 120], [44, 162, 196], [214, 245, 246]],
    [[20, 8, 50], [86, 20, 128], [232, 58, 138], [90, 230, 240]],
    [[48, 22, 26], [128, 58, 38], [212, 132, 62], [255, 226, 168]],
    [[22, 14, 14], [112, 28, 20], [230, 96, 24], [255, 220, 120]],
];

#[derive(Default)]
pub struct Photos {
    specs: HashMap<i64, Option<Persona>>,
    cache: Mutex<HashMap<i64, Vec<u8>>>,
}

impl Photos {
    pub fn contains_key(&self, log_id: &i64) -> bool {
        self.specs.contains_key(log_id)
    }

    pub fn get(&self, log_id: &i64) -> Option<Vec<u8>> {
        let mut cache = self.cache.lock().unwrap();
        if let Some(bytes) = cache.get(log_id) {
            return Some(bytes.clone());
        }
        let bytes = generate(self.specs.get(log_id)?.as_ref(), *log_id);
        cache.insert(*log_id, bytes.clone());
        Some(bytes)
    }

    pub(crate) fn record(&mut self, log_id: i64, persona: Option<Persona>) {
        self.specs.insert(log_id, persona);
    }

    pub(crate) fn put(&mut self, log_id: i64, persona: Option<Persona>, bytes: Vec<u8>) {
        self.specs.insert(log_id, persona);
        self.cache.lock().unwrap().insert(log_id, bytes);
    }
}

fn render(rng: &mut StdRng, palette: &[[u8; 3]; 4]) -> RgbImage {
    let (cx, cy, radius) = (
        rng.random_range(0..SIZE),
        rng.random_range(0..SIZE),
        rng.random_range(30..90) as f32,
    );
    RgbImage::from_fn(SIZE, SIZE, |x, y| {
        let t = (x + y) as f32 / (2 * SIZE) as f32;
        let d2 = (x as f32 - cx as f32).powi(2) + (y as f32 - cy as f32).powi(2);
        let band = ((x / 8 + y / 8) % 2) as f32 * 0.6;
        let idx = (t + (1.0 - d2 / (radius * radius)).clamp(0.0, 1.0) + band).clamp(0.0, 2.999);
        let k = idx as usize;
        let f = idx - k as f32;
        let (a, b) = (palette[k], palette[k + 1]);
        Rgb([0, 1, 2].map(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * f) as u8))
    })
}

pub(crate) fn generate(persona: Option<&Persona>, log_id: i64) -> Vec<u8> {
    let seed = persona.map_or(0xFA11_FA11, Persona::user_id)
        ^ (log_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut rng = StdRng::seed_from_u64(seed);
    let palette = &PALETTES[rng.random_range(0..PALETTES.len())];
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(render(&mut rng, palette))
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("failed to encode seed photo");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::people::generate_people;
    use std::collections::HashSet;

    #[test]
    fn photos_are_deterministic_distinct_and_detailed() {
        let cast = generate_people(0x5EED_2026, 7);
        let mut seen = HashSet::new();
        for persona in &cast {
            for log_id in 1..=4 {
                let png = generate(Some(persona), log_id);
                assert_eq!(png, generate(Some(persona), log_id));
                assert!(seen.insert(png.clone()), "duplicate photo");
                let img = image::load_from_memory(&png).unwrap().to_luma8();
                let values: Vec<f64> = img.pixels().map(|p| f64::from(p.0[0])).collect();
                let mean = values.iter().sum::<f64>() / values.len() as f64;
                let variance =
                    values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64;
                assert!(variance.sqrt() > 10.0, "photo is too flat");
            }
        }
        assert_eq!(generate(None, 1), generate(None, 1));
        assert_ne!(generate(None, 1), generate(None, 2));
    }
}

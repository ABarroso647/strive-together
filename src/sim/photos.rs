use std::collections::HashMap;
use std::sync::Mutex;

use image::{Rgb, RgbImage};
use imageproc::drawing::draw_filled_circle_mut;
use imageproc::noise::gaussian_noise;
use imageproc::pixelops::interpolate;
use noise::{Fbm, MultiFractal, NoiseFn, Perlin};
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

/// Seed photo specs; PNG bytes render on first `get`.
#[derive(Default)]
pub struct Photos {
    specs: HashMap<i64, Option<Persona>>,
    cache: Mutex<HashMap<i64, Vec<u8>>>,
}

impl Photos {
    /// Whether the log has a photo.
    pub fn contains_key(&self, log_id: &i64) -> bool {
        self.specs.contains_key(log_id)
    }

    /// The 128x128 PNG for `log_id`, rendered on demand.
    /// The 128x128 PNG for `log_id`, rendered on demand.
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

fn shade(palette: &[[u8; 3]; 4], t: f32) -> Rgb<u8> {
    let t = t.clamp(0.0, 1.0) * 3.0;
    let i = (t.floor() as usize).min(2);
    interpolate(Rgb(palette[i]), Rgb(palette[i + 1]), t - i as f32)
}

fn render(rng: &mut StdRng, palette: &[[u8; 3]; 4], seed: u64) -> RgbImage {
    let field = Fbm::<Perlin>::new(seed as u32)
        .set_octaves(4)
        .set_frequency(2.0);
    let mut img = RgbImage::from_fn(SIZE, SIZE, |x, y| {
        let n = field.get([x as f64 / 48.0, y as f64 / 48.0]);
        shade(palette, (y as f64 / SIZE as f64 * 0.65 + n * 0.45) as f32)
    });
    for _ in 0..rng.random_range(4..9) {
        let at = (
            rng.random_range(0..SIZE as i32),
            rng.random_range(0..SIZE as i32),
        );
        draw_filled_circle_mut(
            &mut img,
            at,
            rng.random_range(8..26),
            shade(palette, rng.random_range(0.7..1.0)),
        );
    }
    let img = imageproc::filter::gaussian_blur_f32(&img, rng.random_range(1.5..3.0));
    gaussian_noise(&img, 0.0, 3.0, seed)
}

pub(crate) fn generate(persona: Option<&Persona>, log_id: i64) -> Vec<u8> {
    let seed = persona.map_or(0xFA11_FA11, Persona::user_id)
        ^ (log_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut rng = StdRng::seed_from_u64(seed);
    let palette = &PALETTES[rng.random_range(0..PALETTES.len())];
    let img = render(&mut rng, palette, seed);
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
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
                let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
                    .unwrap()
                    .to_luma8();
                let mean =
                    img.pixels().map(|p| p.0[0] as f64).sum::<f64>() / img.pixels().len() as f64;
                let variance = img
                    .pixels()
                    .map(|p| (p.0[0] as f64 - mean).powi(2))
                    .sum::<f64>()
                    / img.pixels().len() as f64;
                assert!(variance.sqrt() > 10.0, "photo is too flat");
            }
        }
        assert_eq!(generate(None, 1), generate(None, 1));
        assert_ne!(generate(None, 1), generate(None, 2));
    }
}

use std::collections::HashMap;
use std::sync::Mutex;

use image::{ImageEncoder, Rgb, RgbImage};
use imageproc::drawing::draw_filled_circle_mut;
use imageproc::noise::gaussian_noise;
use imageproc::pixelops::interpolate;
use noise::{Fbm, MultiFractal, NoiseFn, Perlin};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

use super::people::Persona;

const WIDTH: u32 = 600;
const HEIGHT: u32 = 800;
const BASE_WIDTH: u32 = 150;
const BASE_HEIGHT: u32 = 200;
const NOISE_SCALE: f64 = 45.0;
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

fn shade(palette: &[[u8; 3]; 4], t: f32) -> Rgb<u8> {
    let t = t.clamp(0.0, 1.0) * 3.0;
    let i = (t.floor() as usize).min(2);
    interpolate(Rgb(palette[i]), Rgb(palette[i + 1]), t - i as f32)
}

fn render(rng: &mut StdRng, palette: &[[u8; 3]; 4], seed: u64) -> RgbImage {
    let field = Fbm::<Perlin>::new(seed as u32)
        .set_octaves(4)
        .set_frequency(2.0);
    let mut img = RgbImage::from_fn(BASE_WIDTH, BASE_HEIGHT, |x, y| {
        let n = field.get([x as f64 / NOISE_SCALE, y as f64 / NOISE_SCALE]);
        shade(
            palette,
            (y as f64 / BASE_HEIGHT as f64 * 0.65 + n * 0.45) as f32,
        )
    });
    for _ in 0..rng.random_range(4..9) {
        let at = (
            rng.random_range(0..BASE_WIDTH as i32),
            rng.random_range(0..BASE_HEIGHT as i32),
        );
        let tint = shade(palette, rng.random_range(0.7..1.0));
        draw_filled_circle_mut(&mut img, at, rng.random_range(9..28), tint);
    }
    let img = imageproc::filter::gaussian_blur_f32(&img, rng.random_range(0.8..1.8));
    let img = gaussian_noise(&img, 0.0, 6.0, seed);
    image::imageops::resize(&img, WIDTH, HEIGHT, image::imageops::FilterType::Triangle)
}

pub(crate) fn generate(persona: Option<&Persona>, log_id: i64) -> Vec<u8> {
    let seed = persona.map_or(0xFA11_FA11, Persona::user_id)
        ^ (log_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut rng = StdRng::seed_from_u64(seed);
    let palette = &PALETTES[rng.random_range(0..PALETTES.len())];
    let mut out = Vec::new();
    let img = render(&mut rng, palette, seed);
    image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    )
    .write_image(img.as_raw(), WIDTH, HEIGHT, image::ExtendedColorType::Rgb8)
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
                let decoded = image::load_from_memory(&png).unwrap();
                assert_eq!(
                    (decoded.width(), decoded.height()),
                    (600, 800),
                    "photo is not phone-sized"
                );
                let img = decoded.to_luma8();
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

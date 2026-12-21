use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage};

const SIZE: u32 = 128;

type Rgb = [f64; 3];

/// Four colour stops from darkest to lightest.
const PALETTES: [[[u8; 3]; 4]; 8] = [
    [[26, 16, 48], [107, 37, 84], [224, 88, 62], [255, 205, 112]],
    [[10, 32, 28], [24, 78, 52], [94, 142, 70], [214, 233, 160]],
    [[7, 25, 56], [16, 78, 120], [44, 162, 196], [214, 245, 246]],
    [[20, 8, 50], [86, 20, 128], [232, 58, 138], [90, 230, 240]],
    [[48, 22, 26], [128, 58, 38], [212, 132, 62], [255, 226, 168]],
    [
        [18, 28, 52],
        [52, 92, 128],
        [132, 186, 212],
        [240, 250, 255],
    ],
    [[22, 14, 14], [112, 28, 20], [230, 96, 24], [255, 220, 120]],
    [[8, 20, 46], [18, 84, 92], [80, 196, 150], [232, 250, 190]],
];

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(mix64(seed))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix64(self.0)
    }

    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    fn pick(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

struct Blob {
    cx: f64,
    cy: f64,
    rx: f64,
    ry: f64,
    color: Rgb,
    strength: f64,
}

fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn hash2(x: i32, y: i32, seed: u64) -> f64 {
    let h = seed
        ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    (mix64(h) >> 11) as f64 / (1u64 << 53) as f64
}

fn smooth(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

fn value_noise(x: f64, y: f64, seed: u64) -> f64 {
    let xi = x.floor();
    let yi = y.floor();
    let (x0, y0) = (xi as i32, yi as i32);
    let sx = smooth(x - xi);
    let sy = smooth(y - yi);
    let top = hash2(x0, y0, seed) * (1.0 - sx) + hash2(x0 + 1, y0, seed) * sx;
    let bottom = hash2(x0, y0 + 1, seed) * (1.0 - sx) + hash2(x0 + 1, y0 + 1, seed) * sx;
    top * (1.0 - sy) + bottom * sy
}

fn fbm(x: f64, y: f64, seed: u64, octaves: u32) -> f64 {
    let (mut freq, mut amp) = (1.0, 1.0);
    let (mut sum, mut norm) = (0.0, 0.0);
    for octave in 0..octaves {
        let octave_seed = seed ^ (octave as u64).wrapping_mul(0x9E37_79B9);
        sum += amp * value_noise(x * freq, y * freq, octave_seed);
        norm += amp;
        freq *= 2.0;
        amp *= 0.5;
    }
    sum / norm
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn palette_color(palette: &[[u8; 3]; 4], t: f64) -> Rgb {
    let t = t.clamp(0.0, 1.0) * 3.0;
    let idx = (t.floor() as usize).min(2);
    let local = t - idx as f64;
    let a = palette[idx];
    let b = palette[idx + 1];
    mix(
        [a[0] as f64, a[1] as f64, a[2] as f64],
        [b[0] as f64, b[1] as f64, b[2] as f64],
        local,
    )
}

fn blob_weight(blob: &Blob, u: f64, v: f64, edge: f64) -> f64 {
    let dx = (u - blob.cx) / blob.rx;
    let dy = (v - blob.cy) / blob.ry;
    let r = (dx * dx + dy * dy).sqrt();
    if r >= 1.0 {
        return 0.0;
    }
    if edge <= 0.0 {
        let t = 1.0 - r;
        blob.strength * t * t
    } else {
        let t = ((1.0 - r) / edge).min(1.0);
        blob.strength * smooth(t)
    }
}

fn render_landscape(rng: &mut Rng, palette: &[[u8; 3]; 4], phase: f64) -> Vec<Rgba<u8>> {
    let horizon = rng.range(0.42, 0.68);
    let sun_x = rng.range(0.12, 0.88);
    let sun_y = rng.range(0.08, horizon * 0.72);
    let sun_r = rng.range(0.07, 0.16);
    let sun_color = palette_color(palette, rng.range(0.85, 1.0));
    let cloud_seed = rng.next_u64();
    let ridge_seeds = [rng.next_u64(), rng.next_u64(), rng.next_u64()];
    let light = palette_color(palette, 0.95);

    let mut pixels = Vec::with_capacity((SIZE * SIZE) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let u = x as f64 / (SIZE - 1) as f64;
            let v = y as f64 / (SIZE - 1) as f64;
            let sky = if v < horizon {
                let t = (v / horizon).clamp(0.0, 1.0);
                let mut color = palette_color(palette, 0.28 + 0.66 * t);
                let clouds = fbm(u * 3.0 + phase, v * 5.0 + phase * 0.3, cloud_seed, 4);
                let cloud = smooth(((clouds - 0.48) / 0.24).clamp(0.0, 1.0)) * (1.0 - 0.5 * t);
                color = mix(color, light, cloud * 0.55);

                let dx = u - sun_x;
                let dy = v - sun_y;
                let dist = (dx * dx + dy * dy).sqrt();
                let glow_r = sun_r * 2.8;
                if dist < glow_r {
                    let g = 1.0 - dist / glow_r;
                    color = mix(color, sun_color, g * g * 0.45);
                }
                if dist < sun_r {
                    let core = mix(sun_color, [255.0, 255.0, 255.0], 0.35);
                    color = mix(color, core, 0.85);
                }
                color
            } else {
                palette_color(palette, 0.08)
            };

            let mut color = sky;
            for (k, ridge_seed) in ridge_seeds.iter().enumerate() {
                let kf = k as f64;
                let n = fbm(
                    u * (2.2 + 1.1 * kf) + phase * 0.5,
                    kf * 3.7 + phase,
                    *ridge_seed,
                    3,
                );
                let boundary = horizon + 0.02 + 0.11 * kf + (n - 0.55) * (0.14 + 0.08 * kf);
                if v >= boundary {
                    let base_t = [0.34, 0.20, 0.07][k];
                    let mut ground = palette_color(palette, base_t);
                    let tex = fbm(u * 6.0 + phase, v * 6.0, ridge_seed ^ 0x55, 2);
                    ground = mix(ground, [0.0, 0.0, 0.0], tex * 0.35);
                    if k == 0 {
                        ground = mix(ground, palette_color(palette, 0.75), 0.18);
                    }
                    color = ground;
                }
            }
            pixels.push(apply_vignette(color, u, v));
        }
    }
    pixels
}

fn render_bokeh(rng: &mut Rng, palette: &[[u8; 3]; 4], phase: f64) -> Vec<Rgba<u8>> {
    let slope = rng.range(-0.6, 0.6);
    let background_seed = rng.next_u64();
    let count = 6 + rng.pick(6);
    let blobs: Vec<Blob> = (0..count)
        .map(|_| {
            let radius = rng.range(0.10, 0.32);
            let ry = if rng.unit() < 0.3 {
                radius * rng.range(1.4, 2.1)
            } else {
                radius
            };
            Blob {
                cx: rng.range(-0.05, 1.05),
                cy: rng.range(-0.05, 1.05),
                rx: radius,
                ry,
                color: palette_color(palette, rng.range(0.65, 1.0)),
                strength: rng.range(0.35, 0.8),
            }
        })
        .collect();

    let mut pixels = Vec::with_capacity((SIZE * SIZE) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let u = x as f64 / (SIZE - 1) as f64;
            let v = y as f64 / (SIZE - 1) as f64;
            let n = fbm(u * 2.2 + phase, v * 2.2 + phase * 0.7, background_seed, 3);
            let t = (0.5 + slope * (u - 0.5) + (v - 0.5) * 0.6 + (n - 0.5) * 0.5).clamp(0.0, 1.0);
            let mut color = palette_color(palette, 0.10 + 0.80 * t);
            for blob in &blobs {
                let w = blob_weight(blob, u, v, 0.55);
                if w > 0.0 {
                    color = mix(color, blob.color, w.min(0.85));
                }
            }
            pixels.push(apply_vignette(color, u, v));
        }
    }
    pixels
}

fn render_plasma(rng: &mut Rng, palette: &[[u8; 3]; 4], phase: f64) -> Vec<Rgba<u8>> {
    let warp_a = rng.next_u64();
    let warp_b = rng.next_u64();
    let field = rng.next_u64();
    let light = palette_color(palette, 0.98);
    let count = 3 + rng.pick(4);
    let blobs: Vec<Blob> = (0..count)
        .map(|_| {
            let radius = rng.range(0.12, 0.3);
            Blob {
                cx: rng.range(0.05, 0.95),
                cy: rng.range(0.05, 0.95),
                rx: radius,
                ry: radius * rng.range(0.7, 1.4),
                color: palette_color(palette, rng.range(0.7, 1.0)),
                strength: rng.range(0.25, 0.55),
            }
        })
        .collect();

    let mut pixels = Vec::with_capacity((SIZE * SIZE) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let u = x as f64 / (SIZE - 1) as f64;
            let v = y as f64 / (SIZE - 1) as f64;
            let wx = fbm(u * 1.8 + phase, v * 1.8, warp_a, 3) - 0.5;
            let wy = fbm(u * 1.8 + phase * 0.7, v * 1.8 + 5.0, warp_b, 3) - 0.5;
            let f = fbm(
                u * 2.6 + wx * 2.4 + phase,
                v * 2.6 + wy * 2.4 + phase * 0.6,
                field,
                5,
            );
            let radial = ((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt();
            let base = (0.55 + 0.65 * radial + (f - 0.5) * 0.9).clamp(0.0, 1.0);
            let mut color = palette_color(palette, 0.08 + 0.84 * base);
            let folded = f * 3.0 - (f * 3.0).floor();
            let ridge = 1.0 - (2.0 * folded - 1.0).abs();
            let vein = ((ridge - 0.86) / 0.14).clamp(0.0, 1.0);
            color = mix(color, light, vein * 0.35);
            for blob in &blobs {
                let w = blob_weight(blob, u, v, 0.0);
                if w > 0.0 {
                    color = mix(color, blob.color, w.min(0.8));
                }
            }
            pixels.push(apply_vignette(color, u, v));
        }
    }
    pixels
}

fn apply_vignette(color: Rgb, u: f64, v: f64) -> Rgba<u8> {
    let dx = u - 0.5;
    let dy = v - 0.5;
    let shade = 1.0 - 0.65 * (dx * dx + dy * dy);
    Rgba([
        to_u8(color[0] * shade),
        to_u8(color[1] * shade),
        to_u8(color[2] * shade),
        255,
    ])
}

fn to_u8(v: f64) -> u8 {
    v.clamp(0.0, 255.0).round() as u8
}

pub(crate) fn generate(slot: usize, log_id: i64) -> Vec<u8> {
    let seed = mix64(
        0x5EED_2026u64
            ^ (slot as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93)
            ^ (log_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15),
    );
    let mut rng = Rng::new(seed);
    let palette = &PALETTES[rng.pick(PALETTES.len())];
    let mode = rng.pick(3);
    let phase = rng.range(0.0, 64.0);

    let pixels = match mode {
        0 => render_landscape(&mut rng, palette, phase),
        1 => render_bokeh(&mut rng, palette, phase),
        _ => render_plasma(&mut rng, palette, phase),
    };

    let mut img = RgbaImage::new(SIZE, SIZE);
    for (idx, pixel) in pixels.into_iter().enumerate() {
        img.put_pixel(idx as u32 % SIZE, idx as u32 / SIZE, pixel);
    }
    let mut out = Vec::new();
    PngEncoder::new(&mut out)
        .write_image(img.as_raw(), SIZE, SIZE, ExtendedColorType::Rgba8)
        .expect("failed to encode seed photo");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn photos_are_deterministic_distinct_and_detailed() {
        let mut seen = HashSet::new();
        for log_id in 1..=28i64 {
            let slot = log_id as usize % 7;
            let png = generate(slot, log_id);
            assert_eq!(png, generate(slot, log_id));
            assert!(seen.insert(png.clone()), "duplicate photo for log {log_id}");

            let img = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap();
            assert_eq!(img.to_rgba8().dimensions(), (SIZE, SIZE));

            let luma: Vec<f64> = img.to_luma8().pixels().map(|p| p.0[0] as f64).collect();
            let mean = luma.iter().sum::<f64>() / luma.len() as f64;
            let variance = luma.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / luma.len() as f64;
            assert!(
                variance.sqrt() > 12.0,
                "photo {log_id} is too flat (stddev {:.1})",
                variance.sqrt()
            );
        }
    }
}

use std::io::Cursor;
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageFormat};

/// Discord shows inline attachments at most this many pixels wide.
pub const MAX_WIDTH: u32 = 550;
const MAX_FRAMES: usize = 240;

pub struct Media {
    pub frames: Vec<DynamicImage>,
    pub delays: Vec<Duration>,
}

impl Media {
    pub fn width(&self) -> u32 {
        self.frames[0].width()
    }

    pub fn height(&self) -> u32 {
        self.frames[0].height()
    }

    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }

    pub fn frame_at(&self, elapsed: Duration) -> usize {
        if !self.animated() {
            return 0;
        }
        let mut t = self.position(elapsed);
        for (i, delay) in self.delays.iter().enumerate() {
            if t < *delay {
                return i;
            }
            t -= *delay;
        }
        self.frames.len() - 1
    }

    pub fn until_next_frame(&self, elapsed: Duration) -> Option<Duration> {
        if !self.animated() {
            return None;
        }
        let t = self.position(elapsed);
        let mut boundary = Duration::ZERO;
        for delay in &self.delays {
            boundary += *delay;
            if boundary > t {
                return Some(boundary - t);
            }
        }
        Some(Duration::ZERO)
    }

    fn position(&self, elapsed: Duration) -> Duration {
        let total: Duration = self.delays.iter().sum();
        if total.is_zero() {
            return Duration::ZERO;
        }
        Duration::from_nanos((elapsed.as_nanos() % total.as_nanos()) as u64)
    }
}

pub fn decode(bytes: &[u8]) -> Result<Media, image::ImageError> {
    if image::guess_format(bytes)? == ImageFormat::Gif {
        let frames = GifDecoder::new(Cursor::new(bytes))?
            .into_frames()
            .collect_frames()?;
        let mut images = Vec::with_capacity(frames.len());
        let mut delays = Vec::with_capacity(frames.len());
        for frame in frames {
            let (numer, denom) = frame.delay().numer_denom_ms();
            delays.push(normalize_delay(numer as u64 / denom.max(1) as u64));
            images.push(shrink(DynamicImage::ImageRgba8(frame.into_buffer())));
        }
        let (frames, delays) = limit_frames(images, delays, MAX_FRAMES);
        return Ok(Media { frames, delays });
    }
    Ok(Media {
        frames: vec![shrink(image::load_from_memory(bytes)?)],
        delays: vec![Duration::ZERO],
    })
}

/// Browsers play GIF frames with a delay of 10 ms or less at 100 ms; Discord does the same.
fn normalize_delay(ms: u64) -> Duration {
    Duration::from_millis(if ms <= 10 { 100 } else { ms })
}

fn shrink(image: DynamicImage) -> DynamicImage {
    if image.width() <= MAX_WIDTH {
        return image;
    }
    let height = (image.height() as u64 * MAX_WIDTH as u64 / image.width() as u64).max(1);
    image.resize_exact(MAX_WIDTH, height as u32, FilterType::Triangle)
}

fn limit_frames<T>(frames: Vec<T>, delays: Vec<Duration>, max: usize) -> (Vec<T>, Vec<Duration>) {
    if frames.len() <= max {
        return (frames, delays);
    }
    let step = frames.len().div_ceil(max);
    let kept_delays = delays
        .chunks(step)
        .map(|chunk| chunk.iter().sum())
        .collect();
    let kept_frames = frames.into_iter().step_by(step).collect();
    (kept_frames, kept_delays)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage};

    pub fn gif(width: u32, height: u32, frames: &[(u8, u32)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for &(shade, ms) in frames {
                let buffer =
                    RgbaImage::from_pixel(width, height, Rgba([shade, 0, 255 - shade, 255]));
                encoder
                    .encode_frame(Frame::from_parts(
                        buffer,
                        0,
                        0,
                        Delay::from_numer_denom_ms(ms, 1),
                    ))
                    .unwrap();
            }
        }
        bytes
    }

    #[test]
    fn gif_frames_and_delays_decode_in_order() {
        let media = decode(&gif(8, 4, &[(0, 70), (128, 200), (255, 0)])).unwrap();
        assert_eq!(media.frames.len(), 3);
        assert_eq!(
            media.delays,
            vec![
                Duration::from_millis(70),
                Duration::from_millis(200),
                Duration::from_millis(100)
            ]
        );
        assert_eq!((media.width(), media.height()), (8, 4));
        let middle = media.frames[1].to_rgba8();
        assert!(middle.get_pixel(3, 2)[0] > 100);
        assert!(media.frames[0].to_rgba8().get_pixel(3, 2)[0] < 20);
    }

    #[test]
    fn frame_timing_loops() {
        let media = decode(&gif(2, 2, &[(0, 100), (90, 300), (180, 100)])).unwrap();
        let ms = Duration::from_millis;
        assert_eq!(media.frame_at(ms(0)), 0);
        assert_eq!(media.frame_at(ms(99)), 0);
        assert_eq!(media.frame_at(ms(100)), 1);
        assert_eq!(media.frame_at(ms(450)), 2);
        assert_eq!(media.frame_at(ms(500)), 0);
        assert_eq!(media.frame_at(ms(1150)), 1);
        assert_eq!(media.until_next_frame(ms(150)), Some(ms(250)));
        assert_eq!(media.until_next_frame(ms(520)), Some(ms(80)));
    }

    #[test]
    fn png_is_a_single_still_frame() {
        let png = gym_tracker_bot::images::render_svg_to_png(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#f5c542"/></svg>"##,
            40,
            20,
        )
        .unwrap();
        let media = decode(&png).unwrap();
        assert!(!media.animated());
        assert_eq!((media.width(), media.height()), (40, 20));
        assert_eq!(media.until_next_frame(Duration::from_secs(3)), None);
    }

    #[test]
    fn wide_images_shrink_to_discord_width() {
        let media = decode(&gif(1100, 600, &[(0, 50), (255, 50)])).unwrap();
        assert_eq!((media.width(), media.height()), (550, 300));
    }

    #[test]
    fn long_animations_keep_their_duration_when_frames_are_dropped() {
        let (frames, delays) = limit_frames(
            (0..10).collect::<Vec<_>>(),
            vec![Duration::from_millis(10); 10],
            4,
        );
        assert_eq!(frames, vec![0, 3, 6, 9]);
        assert_eq!(
            delays,
            vec![
                Duration::from_millis(30),
                Duration::from_millis(30),
                Duration::from_millis(30),
                Duration::from_millis(10)
            ]
        );
    }
}

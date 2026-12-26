use std::io::Cursor;
use std::time::Duration;

use gym_tracker_bot::core::FileKind;
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageFormat, Rgba, RgbaImage};

/// Discord shows inline attachments at most this many pixels wide and tall.
pub const MAX_WIDTH: u32 = 550;
pub const MAX_HEIGHT: u32 = 350;
/// Discord's link-preview embeds fit inside this box.
pub const PREVIEW_WIDTH: u32 = 400;
pub const PREVIEW_HEIGHT: u32 = 300;

pub fn bounds(kind: FileKind) -> (u32, u32) {
    match kind {
        FileKind::Attachment => (MAX_WIDTH, MAX_HEIGHT),
        FileKind::LinkPreview => (PREVIEW_WIDTH, PREVIEW_HEIGHT),
    }
}
const MAX_FRAMES: usize = 240;

pub struct Media {
    pub frames: Vec<DynamicImage>,
    pub delays: Vec<Duration>,
}

impl Media {
    pub fn width(&self) -> u32 {
        self.frames[0].width()
    }

    pub fn frame_at(&self, elapsed: Duration) -> usize {
        self.locate(elapsed).0
    }

    pub fn until_next_frame(&self, elapsed: Duration) -> Option<Duration> {
        (self.frames.len() > 1).then(|| self.locate(elapsed).1)
    }

    fn locate(&self, elapsed: Duration) -> (usize, Duration) {
        if self.frames.len() == 1 {
            return (0, Duration::ZERO);
        }
        let total: Duration = self.delays.iter().sum();
        let mut left = if total.is_zero() {
            Duration::ZERO
        } else {
            Duration::from_nanos((elapsed.as_nanos() % total.as_nanos()) as u64)
        };
        for (i, delay) in self.delays.iter().enumerate() {
            if left < *delay {
                return (i, *delay - left);
            }
            left -= *delay;
        }
        (self.frames.len() - 1, Duration::ZERO)
    }
}

pub fn decode_avatar(bytes: &[u8]) -> Result<Media, image::ImageError> {
    let image = image::load_from_memory(bytes)?.to_rgba8();
    let size = image.width().min(image.height()).max(1);
    let square = image::imageops::resize(&image, size, size, FilterType::Triangle);
    let bg = crate::palette::BG_RGB;
    let mut out = image::RgbImage::from_pixel(size, size, image::Rgb(bg));
    let radius = size as f32 / 2.0;
    let center = (size as f32 - 1.0) / 2.0;
    for (x, y, px) in square.enumerate_pixels() {
        let dx = x as f32 - center;
        let dy = y as f32 - center;
        let edge = (radius - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
        let alpha = edge * f32::from(px[3]) / 255.0;
        if alpha <= 0.0 {
            continue;
        }
        let mut rgb = bg;
        for (i, channel) in rgb.iter_mut().enumerate() {
            *channel = (f32::from(bg[i]) * (1.0 - alpha) + f32::from(px[i]) * alpha).round() as u8;
        }
        out.put_pixel(x, y, image::Rgb(rgb));
    }
    Ok(Media {
        frames: vec![DynamicImage::ImageRgb8(out)],
        delays: vec![Duration::ZERO],
    })
}

pub fn decode(bytes: &[u8]) -> Result<Media, image::ImageError> {
    if image::guess_format(bytes)? != ImageFormat::Gif {
        return Ok(Media {
            frames: vec![round_corners(shrink(image::load_from_memory(bytes)?))],
            delays: vec![Duration::ZERO],
        });
    }
    let frames = GifDecoder::new(Cursor::new(bytes))?
        .into_frames()
        .collect_frames()?;
    let mut images = Vec::with_capacity(frames.len());
    let mut delays = Vec::with_capacity(frames.len());
    for frame in frames {
        let (n, d) = frame.delay().numer_denom_ms();
        let ms = n as u64 / d.max(1) as u64;
        delays.push(Duration::from_millis(if ms <= 10 { 100 } else { ms }));
        images.push(round_corners(shrink(DynamicImage::ImageRgba8(
            frame.into_buffer(),
        ))));
    }
    let (frames, delays) = limit_frames(images, delays, MAX_FRAMES);
    Ok(Media { frames, delays })
}

fn shrink(image: DynamicImage) -> DynamicImage {
    if image.width() <= MAX_WIDTH {
        return image;
    }
    let height = (image.height() as u64 * MAX_WIDTH as u64 / image.width() as u64).max(1);
    image.resize_exact(MAX_WIDTH, height as u32, FilterType::Triangle)
}

fn round_corners(image: DynamicImage) -> DynamicImage {
    let rgba = image.to_rgba8();
    let (w, h) = rgba.dimensions();
    let bg = crate::palette::BG_RGB;
    let mut out = RgbaImage::from_pixel(w, h, Rgba([bg[0], bg[1], bg[2], 255]));
    let radius = (w.min(h) as f32 * 0.04).max(3.0);
    let r = radius.min(w as f32 / 2.0).min(h as f32 / 2.0);
    for (x, y, px) in rgba.enumerate_pixels() {
        let cx = x as f32 + 0.5;
        let cy = y as f32 + 0.5;
        let dx = if cx < r {
            r - cx
        } else if cx > w as f32 - r {
            cx - (w as f32 - r)
        } else {
            0.0
        };
        let dy = if cy < r {
            r - cy
        } else if cy > h as f32 - r {
            cy - (h as f32 - r)
        } else {
            0.0
        };
        if dx * dx + dy * dy > r * r {
            continue;
        }
        let a = f32::from(px[3]) / 255.0;
        let mut c = bg;
        for i in 0..3 {
            c[i] = (f32::from(bg[i]) * (1.0 - a) + f32::from(px[i]) * a).round() as u8;
        }
        out.put_pixel(x, y, Rgba([c[0], c[1], c[2], 255]));
    }
    DynamicImage::ImageRgba8(out)
}

fn limit_frames<T>(frames: Vec<T>, delays: Vec<Duration>, max: usize) -> (Vec<T>, Vec<Duration>) {
    if frames.len() <= max {
        return (frames, delays);
    }
    let step = frames.len().div_ceil(max);
    let delays = delays.chunks(step).map(|c| c.iter().sum()).collect();
    (frames.into_iter().step_by(step).collect(), delays)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{gif, png};

    #[test]
    fn gif_still_and_frame_limit_cases() {
        let ms = Duration::from_millis;
        assert_eq!(
            decode(&gif(2, 2, &[(0, 0), (90, 50)])).unwrap().delays,
            [100, 50].map(ms)
        );
        let media = decode(&gif(2, 2, &[(0, 100), (90, 300), (180, 100)])).unwrap();
        assert_eq!(
            [0, 99, 100, 450, 500].map(|t| media.frame_at(ms(t))),
            [0, 0, 1, 2, 0]
        );
        assert_eq!(media.until_next_frame(ms(150)), Some(ms(250)));
        let wide = decode(&gif(1100, 600, &[(0, 50), (255, 50)])).unwrap();
        assert_eq!((wide.width(), wide.frames[0].height()), (550, 300));
        let (frames, delays) = limit_frames((0..10).collect::<Vec<_>>(), vec![ms(10); 10], 4);
        assert_eq!(
            (frames, delays),
            (vec![0, 3, 6, 9], vec![ms(30), ms(30), ms(30), ms(10)])
        );
        let still = decode(&png(40, 20)).unwrap();
        assert_eq!((still.width(), still.frame_at(ms(3000))), (40, 0));
        assert_eq!(still.until_next_frame(ms(3000)), None);
        let flats = still.frames[0].to_rgb8();
        assert_eq!(flats.get_pixel(0, 0).0, crate::palette::BG_RGB);
        assert!((0..40).any(|x| flats.get_pixel(x, 10).0 != crate::palette::BG_RGB));
        let avatar = decode_avatar(&crate::avatars::png("TB", [200, 40, 80])).unwrap();
        let rgb = avatar.frames[0].to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, crate::palette::BG_RGB);
        assert_ne!(rgb.get_pixel(24, 64).0, crate::palette::BG_RGB);
    }
}

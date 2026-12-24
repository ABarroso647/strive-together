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

pub fn decode(bytes: &[u8]) -> Result<Media, image::ImageError> {
    if image::guess_format(bytes)? != ImageFormat::Gif {
        return Ok(Media {
            frames: vec![shrink(image::load_from_memory(bytes)?)],
            delays: vec![Duration::ZERO],
        });
    }
    let frames = GifDecoder::new(Cursor::new(bytes))?
        .into_frames()
        .collect_frames()?;
    let mut images = Vec::with_capacity(frames.len());
    let mut delays = Vec::with_capacity(frames.len());
    for frame in frames {
        let (numer, denom) = frame.delay().numer_denom_ms();
        let ms = numer as u64 / denom.max(1) as u64;
        delays.push(Duration::from_millis(if ms <= 10 { 100 } else { ms }));
        images.push(shrink(DynamicImage::ImageRgba8(frame.into_buffer())));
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

fn limit_frames<T>(frames: Vec<T>, delays: Vec<Duration>, max: usize) -> (Vec<T>, Vec<Duration>) {
    if frames.len() <= max {
        return (frames, delays);
    }
    let step = frames.len().div_ceil(max);
    let delays = delays
        .chunks(step)
        .map(|chunk| chunk.iter().sum())
        .collect();
    (frames.into_iter().step_by(step).collect(), delays)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::gif;
    #[test]
    fn decodes_timing_shrinks_and_limits_gifs() {
        let ms = Duration::from_millis;
        let media = decode(&gif(2, 2, &[(0, 100), (90, 300), (180, 100)])).unwrap();
        assert_eq!(media.delays, [100, 300, 100].map(ms));
        assert_eq!(
            [0, 99, 100, 450, 500, 1150].map(|at| media.frame_at(ms(at))),
            [0, 0, 1, 2, 0, 1]
        );
        assert_eq!(media.until_next_frame(ms(150)), Some(ms(250)));
        assert_eq!(
            decode(&gif(1100, 600, &[(0, 50), (255, 50)]))
                .unwrap()
                .width(),
            550
        );
        let (frames, _) = limit_frames((0..10).collect::<Vec<_>>(), vec![ms(10); 10], 4);
        assert_eq!(frames, [0, 3, 6, 9]);
    }
}

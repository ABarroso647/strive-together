use std::collections::HashMap;
use std::time::{Duration, Instant};

use ratatui::layout::Size;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::SlicedProtocol;

use crate::feed::{Body, Feed, Reply};
use crate::layout::MediaKey;
use crate::media::{self, Media};

#[derive(Default)]
struct Encoded {
    size: Size,
    frames: Vec<Option<SlicedProtocol>>,
    #[cfg(test)]
    encodes: usize,
}

#[derive(Default)]
struct Slot {
    media: Option<Media>,
    started: Option<Instant>,
    encoded: Option<Encoded>,
}

/// Decoded attachments and their terminal encodings; each frame is encoded once per size.
pub struct Images {
    picker: Picker,
    slots: HashMap<MediaKey, Slot>,
    min_frame: Duration,
}

impl Images {
    pub fn new(picker: Picker) -> Self {
        let fps = match picker.protocol_type() {
            ProtocolType::Kitty => 24,
            ProtocolType::Halfblocks => 12,
            ProtocolType::Sixel | ProtocolType::Iterm2 => 8,
        };
        Self {
            picker,
            slots: HashMap::new(),
            min_frame: Duration::from_millis(1000 / fps),
        }
    }

    pub fn protocol_type(&self) -> ProtocolType {
        self.picker.protocol_type()
    }

    pub fn font(&self) -> (u16, u16) {
        let font = self.picker.font_size();
        (font.width, font.height)
    }

    pub fn load(&mut self, feed: &Feed) {
        for entry in &feed.entries {
            if let Body::Reply {
                reply: Reply::Post { id, post, .. },
                ..
            } = &entry.body
            {
                for (i, file) in post.files.iter().enumerate() {
                    self.slots.entry((*id, i)).or_insert_with(|| Slot {
                        media: media::decode(&file.bytes).ok(),
                        ..Slot::default()
                    });
                }
            }
        }
    }

    pub fn size(&self, key: MediaKey) -> Option<(u32, u32)> {
        let media = self.slots.get(&key)?.media.as_ref()?;
        Some((media.width(), media.frames[0].height()))
    }

    /// The protocol for the frame showing at `now`, plus when the next frame is due.
    pub fn frame(
        &mut self,
        key: MediaKey,
        size: Size,
        now: Instant,
    ) -> Option<(&SlicedProtocol, Option<Instant>)> {
        let slot = self.slots.get_mut(&key)?;
        let media = slot.media.as_mut()?;
        let started = *slot.started.get_or_insert(now);
        let elapsed = now.saturating_duration_since(started);
        let index = media.frame_at(elapsed);
        let next = media
            .until_next_frame(elapsed)
            .map(|wait| now + wait.max(self.min_frame));
        let encoded = slot.encoded.get_or_insert_with(|| Encoded {
            size,
            ..Encoded::default()
        });
        if encoded.size != size || encoded.frames.len() != media.frames.len() {
            encoded.size = size;
            encoded.frames = (0..media.frames.len()).map(|_| None).collect();
        }
        let frame = &mut encoded.frames[index];
        if frame.is_none() {
            *frame =
                SlicedProtocol::new(&self.picker, media.frames[index].clone(), Some(size)).ok();
            #[cfg(test)]
            {
                encoded.encodes += 1;
            }
        }
        frame.as_ref().map(|protocol| (protocol, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::steps;
    use crate::fixture::{bot_post, feed, gif};
    use gym_tracker_bot::core::File;
    use ratatui_image::picker::ProtocolType;

    fn gif_feed() -> Feed {
        let mut feed = feed();
        let bytes = gif(20, 20, &[(0, 20), (200, 20)]);
        let post = File {
            name: "race.gif".into(),
            bytes,
        };
        feed.apply(&steps(&[bot_post(1, "", vec![post])])[0]);
        feed
    }

    #[test]
    fn gif_frames_encode_once_and_respect_fps_cap() {
        let feed = gif_feed();
        let mut images = Images::new(Picker::halfblocks());
        images.load(&feed);
        let size = Size::new(2, 1);
        let t0 = Instant::now();
        assert_eq!(images.size((1, 0)), Some((20, 20)));
        let (_, next) = images.frame((1, 0), size, t0).unwrap();
        assert_eq!(next, Some(t0 + Duration::from_millis(83)));
        let (_, next) = images
            .frame((1, 0), size, t0 + Duration::from_millis(25))
            .unwrap();
        assert_eq!(next, Some(t0 + Duration::from_millis(108)));
        images
            .frame((1, 0), size, t0 + Duration::from_millis(5))
            .unwrap();
        let encoded = images.slots[&(1, 0)].encoded.as_ref().unwrap();
        assert_eq!(encoded.encodes, 2);
        assert_eq!(encoded.frames.len(), 2);
        assert!(encoded.frames.iter().all(Option::is_some));

        let mut picker = Picker::halfblocks();
        picker.set_protocol_type(ProtocolType::Kitty);
        let mut kitty = Images::new(picker);
        kitty.load(&feed);
        let (_, next) = kitty.frame((1, 0), size, t0).unwrap();
        assert_eq!(next, Some(t0 + Duration::from_millis(41)));
    }
}

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ratatui::layout::Size;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::sliced::SlicedProtocol;

use crate::feed::{Body, Feed};
use crate::layout::MediaKey;
use crate::media::{self, Media};

struct Encoded {
    size: Size,
    frames: Vec<Option<SlicedProtocol>>,
}

/// Decoded attachments and their terminal encodings; each frame is encoded once per size.
pub struct Images {
    picker: Picker,
    media: HashMap<MediaKey, Option<Media>>,
    started: HashMap<MediaKey, Instant>,
    encoded: HashMap<MediaKey, Encoded>,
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
            media: HashMap::new(),
            started: HashMap::new(),
            encoded: HashMap::new(),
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
            if let Body::Post { id, post, .. } = &entry.body {
                for (i, file) in post.files.iter().enumerate() {
                    self.media
                        .entry((*id, i))
                        .or_insert_with(|| media::decode(&file.bytes).ok());
                }
            }
        }
    }

    pub fn size(&self, key: MediaKey) -> Option<(u32, u32)> {
        let media = self.media.get(&key)?.as_ref()?;
        Some((media.width(), media.height()))
    }

    /// The protocol for the frame showing at `now`, plus when the next frame is due.
    pub fn frame(
        &mut self,
        key: MediaKey,
        size: Size,
        now: Instant,
    ) -> Option<(&SlicedProtocol, Option<Instant>)> {
        let media = self.media.get(&key)?.as_ref()?;
        let started = *self.started.entry(key).or_insert(now);
        let elapsed = now.saturating_duration_since(started);
        let index = media.frame_at(elapsed);
        let next = media
            .until_next_frame(elapsed)
            .map(|wait| now + wait.max(self.min_frame));
        let encoded = self.encoded.entry(key).or_insert_with(|| Encoded {
            size,
            frames: Vec::new(),
        });
        if encoded.size != size || encoded.frames.len() != media.frames.len() {
            encoded.size = size;
            encoded.frames = (0..media.frames.len()).map(|_| None).collect();
        }
        let slot = &mut encoded.frames[index];
        if slot.is_none() {
            *slot = SlicedProtocol::new(&self.picker, media.frames[index].clone(), Some(size)).ok();
        }
        slot.as_ref().map(|protocol| (protocol, next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::steps;
    use crate::media::tests::gif;
    use chrono::{TimeZone, Utc};
    use gym_tracker_bot::core::{File, Post};
    use gym_tracker_bot::sim::{Author, Event};

    #[test]
    fn gif_frames_advance_and_respect_the_fps_cap() {
        let mut feed = Feed::new(Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap());
        for step in steps(&[Event::Post {
            id: 1,
            author: Author::Bot,
            post: Post {
                content: String::new(),
                files: vec![File {
                    name: "race.gif".into(),
                    bytes: gif(20, 20, &[(0, 20), (200, 20)]),
                }],
                react_with: Vec::new(),
            },
        }]) {
            feed.apply(&step);
        }
        let mut images = Images::new(Picker::halfblocks());
        images.load(&feed);
        assert_eq!(images.size((1, 0)), Some((20, 20)));
        let t0 = Instant::now();
        let size = Size::new(2, 1);
        let (_, next) = images.frame((1, 0), size, t0).unwrap();
        assert_eq!(next, Some(t0 + Duration::from_millis(83)));
        images
            .frame((1, 0), size, t0 + Duration::from_millis(25))
            .unwrap();
        let encoded = &images.encoded[&(1, 0)];
        assert!(encoded.frames.iter().all(Option::is_some));
    }
}

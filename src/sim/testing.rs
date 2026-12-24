//! Helpers shared by sim tests and the fuzz target.

use chrono::{DateTime, TimeZone, Utc};

use super::{Driver, Event};
use crate::core::Post;

/// Extract `(post_id, post)` pairs from `events`.
pub fn posts(events: &[Event]) -> Vec<(usize, &Post)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Post { id, post, .. } => Some((*id, post)),
            _ => None,
        })
        .collect()
}

/// Return the only post in `events`, panicking if there are zero or several.
pub fn only_post(events: &[Event]) -> (usize, &Post) {
    let found = posts(events);
    assert_eq!(found.len(), 1, "{events:?}");
    found[0]
}

/// Find the first post at or after `start` whose content contains `needle`.
pub fn post_at<'a>(events: &'a [Event], start: usize, needle: &str) -> (usize, &'a Post) {
    let found = events[start..]
        .iter()
        .enumerate()
        .find_map(|(i, e)| match e {
            Event::Post { post, .. } if post.content.contains(needle) => Some((start + i, post)),
            _ => None,
        });
    found.unwrap_or_else(|| panic!("missing post {needle}"))
}

/// Parse the numeric ids from `<@id>` mentions in `content`.
pub fn mention_ids(content: &str) -> Vec<u64> {
    content
        .split("<@")
        .skip(1)
        .filter_map(|rest| rest.split_once('>'))
        .filter_map(|(id, _)| id.parse().ok())
        .collect()
}

/// Resolve `<@id>` mentions in `content` through `driver.mention`.
pub fn mentioned(driver: &dyn Driver, content: &str) -> Vec<String> {
    mention_ids(content)
        .into_iter()
        .filter_map(|id| driver.mention(id))
        .collect()
}

/// A 2026 UTC timestamp used by scenario and sim assertions.
pub fn at(month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, month, day, hour, minute, 0)
        .unwrap()
}

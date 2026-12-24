use super::images;
use super::stats::Wrapped;
use crate::Error;
use crate::core::{People, Post};
use crate::util::mention::mention;

const DISCORD_CONTENT_LIMIT: usize = 2000;
pub(super) const ENDING_SUFFIX: &str =
    " has ended — and with it, we now have our final results as follows:";

/// Lead-in posts tagging every season participant, kept within Discord's content limit.
/// Normally one post; a season with too many participants for one message splits the
/// remaining mentions into follow-up posts before the wrapped begins.
pub(super) fn lead_in_posts(w: &Wrapped) -> Vec<Post> {
    let wording = format!("**{}**{ENDING_SUFFIX}", w.season_name);
    let mut mentions = w.members.iter().map(|m| mention(m.user_id));
    let Some(first) = mentions.next() else {
        return vec![Post::text(wording)];
    };
    let suffix = format!("\n{wording}");
    let limit = DISCORD_CONTENT_LIMIT.saturating_sub(suffix.chars().count());
    let mut lines = Vec::new();
    let mut line = first;
    for next in mentions {
        if line.len() + 1 + next.len() > limit {
            lines.push(line);
            line = next;
        } else {
            line.push(' ');
            line.push_str(&next);
        }
    }
    lines.push(line);
    lines
        .into_iter()
        .enumerate()
        .map(|(i, line)| Post::text(if i == 0 { line + &suffix } else { line }))
        .collect()
}

/// The recap messages in posting order, from the participant lead-in to the final standings.
/// `hyped_photo` is the most hyped workout's photo, freshly downloaded.
pub fn wrapped_posts(
    w: &Wrapped,
    people: &People,
    hyped_photo: Option<&[u8]>,
) -> Result<Vec<Post>, Error> {
    let season = &w.season_name;
    let mut posts = lead_in_posts(w);
    let mut add = |content: String, name: &str, bytes: Vec<u8>| {
        posts.push(Post::with_file(content, name, bytes));
    };
    let bytes = images::headline_png(w)?;
    add(format!("🏁 **{} Wrapped**", season), "wrapped.png", bytes);
    if let Some(h) = &w.hyped {
        let content = format!(
            "🔥 **Most hyped workout**: {}'s {} session got {} 🔥",
            mention(h.user_id),
            h.activity_type,
            h.fires
        );
        let bytes = images::hyped_png(w, h, people, hyped_photo)?;
        add(content, "most_hyped.png", bytes);
    }
    let m = w.most_consistent();
    let content = format!(
        "🎯 **Most consistent**: {} hit {} of their weekly goals",
        mention(m.user_id),
        images::pct(m.rate())
    );
    let bytes = images::consistency_png(w, people)?;
    add(content, "most_consistent.png", bytes);
    let bytes = images::cards_png(w, people)?;
    add("🪪 **Everyone's season**".into(), "everyone.png", bytes);
    let content = format!("🪦 **Last place**: {}", mention(w.last_place().user_id));
    let bytes = images::last_place_png(w, people)?;
    add(content, "last_place.png", bytes);
    let bytes = images::race_gif(w)?;
    add("📈 **Who led, week by week**".into(), "race.gif", bytes);
    let content = format!(
        "🏆 **{season} champion: {}**",
        mention(w.champion().user_id)
    );
    let bytes = images::podium_gif(w, people)?;
    add(content, "champion.gif", bytes);
    let bytes = images::standings_png(w)?;
    add("📊 **Final standings**".into(), "standings.png", bytes);
    Ok(posts)
}

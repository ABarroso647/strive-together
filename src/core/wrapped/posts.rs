use super::images;
use super::stats::{Hyped, Member, Wrapped};
use crate::Error;
use crate::core::{People, Post};
use crate::util::mention::mention;

const DISCORD_CONTENT_LIMIT: usize = 2000;
pub const EVERYONE: &str = "🪪 **Everyone's season**";
pub const RACE: &str = "📈 **Who led, week by week**";
pub const STANDINGS: &str = "📊 **Final standings**";

/// The sentence after the participant mentions.
pub fn lead_in(season: &str) -> String {
    format!("**{season}** has ended — and with it, we now have our final results as follows:")
}

pub fn headline(season: &str) -> String {
    format!("🏁 **{season} Wrapped**")
}

pub fn most_hyped(h: &Hyped) -> String {
    format!(
        "🔥 **Most hyped workout**: {}'s {} session got {} 🔥",
        mention(h.user_id),
        h.activity_type,
        h.fires
    )
}

pub fn most_consistent(m: &Member) -> String {
    format!(
        "🎯 **Most consistent**: {} hit {} of their weekly goals",
        mention(m.user_id),
        images::pct(m.rate())
    )
}

pub fn last_place(m: &Member) -> String {
    format!("🪦 **Last place**: {}", mention(m.user_id))
}

pub fn champion(season: &str, m: &Member) -> String {
    format!("🏆 **{season} champion: {}**", mention(m.user_id))
}

/// Lead-in posts tagging every season participant, kept within Discord's content limit.
/// Normally one post; a season with too many participants for one message splits the
/// remaining mentions into follow-up posts before the wrapped begins.
pub(super) fn lead_in_posts(w: &Wrapped) -> Vec<Post> {
    let wording = lead_in(&w.season_name);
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
    add(headline(season), "wrapped.png", bytes);
    if let Some(h) = &w.hyped {
        let bytes = images::hyped_png(w, h, people, hyped_photo)?;
        add(most_hyped(h), "most_hyped.png", bytes);
    }
    let bytes = images::consistency_png(w, people)?;
    add(
        most_consistent(w.most_consistent()),
        "most_consistent.png",
        bytes,
    );
    let bytes = images::cards_png(w, people)?;
    add(EVERYONE.into(), "everyone.png", bytes);
    let bytes = images::last_place_png(w, people)?;
    add(last_place(w.last_place()), "last_place.png", bytes);
    let bytes = images::race_gif(w)?;
    add(RACE.into(), "race.gif", bytes);
    let bytes = images::podium_gif(w, people)?;
    add(champion(season, w.champion()), "champion.gif", bytes);
    let bytes = images::standings_png(w)?;
    add(STANDINGS.into(), "standings.png", bytes);
    Ok(posts)
}

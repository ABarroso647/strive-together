use poise::serenity_prelude::{
    self as serenity, ChannelId, CreateAttachment, CreateMessage, GuildId, Http, ReactionType,
    UserId,
};

use crate::core::{People, Person, Post};

/// Looks up guild display names; members that can't be fetched fall back to the `People` default.
pub async fn fetch_people(http: &Http, guild_id: u64, user_ids: &[u64]) -> People {
    let guild = GuildId::new(guild_id);
    let mut people = People::default();
    for &user_id in user_ids {
        if let Ok(member) = guild.member(http, UserId::new(user_id)).await {
            people.insert(
                user_id,
                Person {
                    name: member.display_name().to_string(),
                    avatar_png: None,
                },
            );
        }
    }
    people
}

/// Sends a core `Post` to a channel and adds its reactions (best-effort).
pub async fn send_post(
    http: &Http,
    channel: ChannelId,
    post: Post,
) -> Result<serenity::Message, serenity::Error> {
    let mut message = CreateMessage::new().content(post.content);
    for file in post.files {
        message = message.add_file(CreateAttachment::bytes(file.bytes, file.name));
    }
    let sent = channel.send_message(http, message).await?;
    for emoji in post.react_with {
        let _ = sent.react(http, ReactionType::Unicode(emoji)).await;
    }
    Ok(sent)
}

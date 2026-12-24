use poise::serenity_prelude::{
    self as serenity, ChannelId, CreateAttachment, CreateMessage, GuildId, Http, ReactionType,
    UserId,
};

use crate::core::{People, Person, Post};

pub async fn fetch_people(http: &Http, guild_id: u64, user_ids: &[u64]) -> People {
    let guild = GuildId::new(guild_id);
    let mut people = People::default();
    for &uid in user_ids {
        if let Ok(member) = guild.member(http, UserId::new(uid)).await {
            let name = member.display_name().to_string();
            people.insert(
                uid,
                Person {
                    name,
                    avatar_png: None,
                },
            );
        }
    }
    people
}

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

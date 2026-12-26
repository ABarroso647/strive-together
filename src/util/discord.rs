use poise::serenity_prelude::{
    self as serenity, ChannelId, CreateAttachment, CreateMessage, GuildId, Http, ReactionType,
    UserId,
};

use crate::Error;
use crate::core::{People, Person, Post};

pub async fn fetch_people(http: &Http, guild_id: u64, user_ids: &[u64]) -> People {
    fetch_people_with(http, guild_id, user_ids, None).await
}

/// Like [`fetch_people`], also downloading PNG avatars.
pub async fn fetch_people_with_avatars(
    http: &Http,
    client: &reqwest::Client,
    guild_id: u64,
    user_ids: &[u64],
) -> People {
    fetch_people_with(http, guild_id, user_ids, Some(client)).await
}

async fn fetch_people_with(
    http: &Http,
    guild_id: u64,
    user_ids: &[u64],
    avatars: Option<&reqwest::Client>,
) -> People {
    let guild = GuildId::new(guild_id);
    let mut people = People::default();
    for &uid in user_ids {
        if let Ok(member) = guild.member(http, UserId::new(uid)).await {
            let name = member.display_name().to_string();
            let hash = member.avatar.as_ref().or(member.user.avatar.as_ref());
            let avatar_png = match (avatars, hash) {
                (Some(client), Some(hash)) => {
                    let base = if member.avatar.is_some() {
                        format!("https://cdn.discordapp.com/guilds/{guild_id}/users/{uid}/avatars")
                    } else {
                        format!("https://cdn.discordapp.com/avatars/{uid}")
                    };
                    download(client, &format!("{base}/{hash}.png?size=128"))
                        .await
                        .ok()
                }
                _ => None,
            };
            people.insert(uid, Person { name, avatar_png });
        }
    }
    people
}

pub async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, Error> {
    let response = client.get(url).send().await?.error_for_status()?;
    Ok(response.bytes().await?.to_vec())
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

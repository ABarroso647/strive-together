use std::sync::Mutex;

use chrono::{DateTime, Utc};
use poise::CreateReply;
use std::time::Duration;

use poise::serenity_prelude::{
    ButtonStyle as DiscordButtonStyle, ChannelId, ComponentInteractionCollector, CreateActionRow,
    CreateAttachment, CreateButton, CreateInteractionResponse, CreateMessage, GuildId, Http,
    MessageId, ReactionType, UserId,
};

use crate::core::command::{self, Command, Ran};
use crate::core::respond::{Avatars, ButtonStyle, Channel, Prompt, Respond, Visibility};
use crate::core::{People, Person, Post};
use crate::db::gym::models::MessageRef;
use crate::util::clock::Clock;
use crate::{Data, Error};

const REFRESH_URLS: &str = "https://discord.com/api/v10/attachments/refresh-urls";

pub async fn fetch_people(http: &Http, guild_id: u64, user_ids: &[u64]) -> People {
    fetch_people_with(http, guild_id, user_ids, None).await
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

async fn refreshed_download(
    http: &Http,
    client: &reqwest::Client,
    url: &str,
) -> Result<Vec<u8>, Error> {
    let body = serde_json::json!({ "attachment_urls": [url] }).to_string();
    let endpoint = match &http.proxy {
        Some(proxy) => REFRESH_URLS.replace("https://discord.com", proxy.trim_end_matches('/')),
        None => REFRESH_URLS.to_string(),
    };
    let response = client
        .post(endpoint)
        .header("Authorization", http.token())
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await?
        .error_for_status()?;
    let refreshed: serde_json::Value = serde_json::from_slice(&response.bytes().await?)?;
    let fresh = refreshed["refreshed_urls"][0]["refreshed"]
        .as_str()
        .ok_or("no refreshed URL in the response")?;
    download(client, fresh).await
}

/// Channel effects through the Discord HTTP API.
pub struct HttpIo<'a> {
    pub(crate) http: &'a Http,
    clock: Clock,
}

impl<'a> HttpIo<'a> {
    pub fn new(http: &'a Http, clock: Clock) -> Self {
        Self { http, clock }
    }
}

impl Channel for HttpIo<'_> {
    fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    async fn people(&self, guild_id: u64, user_ids: &[u64], avatars: Avatars) -> People {
        match avatars {
            Avatars::Skip => fetch_people(self.http, guild_id, user_ids).await,
            Avatars::Download => {
                let client = reqwest::Client::builder()
                    .timeout(Duration::from_secs(20))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new());
                fetch_people_with(self.http, guild_id, user_ids, Some(&client)).await
            }
        }
    }

    async fn hyped_photo(&self, hyped: &crate::core::wrapped::Hyped) -> Option<Vec<u8>> {
        let url = hyped.photo_url.as_deref()?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .ok()?;
        refreshed_download(self.http, &client, url)
            .await
            .map_err(|e| tracing::warn!("hyped photo unavailable: {e}"))
            .ok()
    }

    async fn send(&self, channel_id: u64, post: Post) -> Result<MessageRef, Error> {
        let mut message = CreateMessage::new().content(post.content);
        for file in post.files {
            message = message.add_file(CreateAttachment::bytes(file.bytes, file.name));
        }
        let sent = ChannelId::new(channel_id)
            .send_message(self.http, message)
            .await?;
        Ok(MessageRef {
            channel_id,
            message_id: sent.id.get(),
        })
    }

    async fn react(&self, message: MessageRef, emoji: &str) -> Result<(), Error> {
        self.http
            .create_reaction(
                ChannelId::new(message.channel_id),
                MessageId::new(message.message_id),
                &ReactionType::Unicode(emoji.to_string()),
            )
            .await?;
        Ok(())
    }
}

/// One slash command interaction; runs shared [`Command`]s and answers through poise.
pub struct Interaction<'a> {
    ctx: poise::Context<'a, Data, Error>,
    last: Mutex<Option<poise::ReplyHandle<'a>>>,
}

impl<'a> Interaction<'a> {
    pub fn new(ctx: poise::Context<'a, Data, Error>) -> Self {
        Self {
            ctx,
            last: Mutex::new(None),
        }
    }

    pub async fn run(&self, command: Command) -> Result<Ran, Error> {
        let guild_id = self.ctx.guild_id().ok_or("Must be used in a guild")?.get();
        let channel_id = self.ctx.channel_id().get();
        let http = HttpIo::new(self.ctx.http(), self.ctx.data().clock);
        let user_id = self.ctx.author().id.get();
        command::run(
            self,
            &http,
            &http,
            &self.ctx.data().db,
            guild_id,
            channel_id,
            user_id,
            command,
        )
        .await
    }

    /// Waits for the prompt just sent and runs its lifecycle: only `prompt.user_id` can click, a click
    /// is acknowledged and deletes the prompt, and after `prompt.timeout_secs` the prompt is edited to
    /// `prompt.timed_out` without buttons. Returns the clicked button id.
    pub async fn await_click(&self, prompt: &Prompt) -> Result<Option<String>, Error> {
        let handle = self
            .last
            .lock()
            .unwrap()
            .take()
            .ok_or("The prompt was not sent")?;
        let message_id = handle.message().await?.id;
        let user_id = UserId::new(prompt.user_id);
        let clicked = ComponentInteractionCollector::new(self.ctx.serenity_context())
            .filter(move |i| i.message.id == message_id && i.user.id == user_id)
            .timeout(Duration::from_secs(prompt.timeout_secs))
            .await;
        let Some(click) = clicked else {
            if let Err(e) = handle.edit(self.ctx, timed_out_reply(prompt)).await {
                tracing::warn!("Failed to mark the prompt {message_id} as timed out: {e}");
            }
            return Ok(None);
        };
        click
            .create_response(
                self.ctx.serenity_context(),
                CreateInteractionResponse::Acknowledge,
            )
            .await?;
        handle.delete(self.ctx).await.ok();
        Ok(Some(click.data.custom_id))
    }

    async fn send(&self, reply: CreateReply) -> Result<(), Error> {
        let handle = self.ctx.send(reply).await?;
        *self.last.lock().unwrap() = Some(handle);
        Ok(())
    }
}

fn text_reply(content: String, visibility: Visibility) -> CreateReply {
    let reply = CreateReply::default().content(content);
    match visibility {
        Visibility::Ephemeral => reply.ephemeral(true),
        Visibility::Public => reply,
    }
}

fn prompt_reply(prompt: &Prompt) -> CreateReply {
    let buttons = prompt
        .buttons
        .iter()
        .map(|b| {
            CreateButton::new(b.id)
                .label(&b.label)
                .style(match b.style {
                    ButtonStyle::Primary => DiscordButtonStyle::Primary,
                    ButtonStyle::Secondary => DiscordButtonStyle::Secondary,
                    ButtonStyle::Success => DiscordButtonStyle::Success,
                })
        })
        .collect();
    text_reply(prompt.content.clone(), Visibility::Ephemeral)
        .components(vec![CreateActionRow::Buttons(buttons)])
}

fn timed_out_reply(prompt: &Prompt) -> CreateReply {
    CreateReply::default()
        .content(prompt.timed_out)
        .components(Vec::new())
}

impl Respond for Interaction<'_> {
    async fn defer(&self, visibility: Visibility) -> Result<(), Error> {
        match visibility {
            Visibility::Ephemeral => self.ctx.defer_ephemeral().await?,
            Visibility::Public => self.ctx.defer().await?,
        }
        Ok(())
    }

    async fn reply(&self, content: String, visibility: Visibility) -> Result<(), Error> {
        self.send(text_reply(content, visibility)).await
    }

    async fn prompt(&self, prompt: &Prompt) -> Result<(), Error> {
        self.send(prompt_reply(prompt)).await
    }

    async fn replied(&self) -> Option<MessageRef> {
        let handle = self.last.lock().unwrap().take()?;
        let message = handle.message().await.ok()?;
        Some(MessageRef {
            channel_id: message.channel_id.get(),
            message_id: message.id.get(),
        })
    }
}

#[cfg(test)]
mod tests {
    use poise::serenity_prelude::{
        CreateInteractionResponseFollowup, CreateInteractionResponseMessage,
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::core::loa;
    use crate::core::respond::Button;

    const EPHEMERAL_FLAG: u64 = 1 << 6;

    fn followup(reply: CreateReply) -> Value {
        let builder = reply.to_slash_followup_response(CreateInteractionResponseFollowup::new());
        serde_json::to_value(builder).unwrap()
    }

    fn initial(reply: CreateReply) -> Value {
        let builder = reply.to_slash_initial_response(CreateInteractionResponseMessage::new());
        serde_json::to_value(builder).unwrap()
    }

    fn ephemeral(json: &Value) -> bool {
        json["flags"].as_u64().unwrap_or(0) & EPHEMERAL_FLAG != 0
    }

    fn prompt() -> Prompt {
        let button = |id, label: &str, style| Button {
            id,
            label: label.to_string(),
            style,
        };
        Prompt {
            content: "prompt".into(),
            buttons: vec![
                button(loa::CONFIRM_EXTRA, "extra", ButtonStyle::Success),
                button(loa::CONFIRM, "confirm", ButtonStyle::Primary),
                button(loa::CANCEL, "cancel", ButtonStyle::Secondary),
            ],
            user_id: 7,
            timeout_secs: loa::PROMPT_TIMEOUT_SECS,
            timed_out: loa::TIMED_OUT,
        }
    }

    #[test]
    fn replies_are_ephemeral_only_when_the_plan_says_so() {
        for visibility in [Visibility::Public, Visibility::Ephemeral] {
            let content = format!("{visibility:?}");
            for json in [
                initial(text_reply(content.clone(), visibility)),
                followup(text_reply(content.clone(), visibility)),
            ] {
                assert_eq!(json["content"], content.as_str());
                assert_eq!(
                    ephemeral(&json),
                    visibility == Visibility::Ephemeral,
                    "{json}"
                );
            }
        }
    }

    #[test]
    fn prompt_is_one_ephemeral_row_of_its_buttons() {
        let prompt = prompt();
        let json = followup(prompt_reply(&prompt));
        assert!(ephemeral(&json), "{json}");
        assert_eq!(json["content"], prompt.content.as_str());
        let rows = json["components"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let buttons: Vec<_> = rows[0]["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                (
                    b["custom_id"].clone(),
                    b["label"].clone(),
                    b["style"].clone(),
                )
            })
            .collect();
        let style = |s| match s {
            ButtonStyle::Primary => 1,
            ButtonStyle::Secondary => 2,
            ButtonStyle::Success => 3,
        };
        let expected: Vec<_> = prompt
            .buttons
            .iter()
            .map(|b| (json!(b.id), json!(b.label), json!(style(b.style))))
            .collect();
        assert_eq!(buttons, expected);
    }

    #[test]
    fn timed_out_prompt_loses_its_buttons() {
        let prompt = prompt();
        let json = followup(timed_out_reply(&prompt));
        assert_eq!(json["content"], prompt.timed_out);
        assert_eq!(json["components"], json!([]));
    }
}

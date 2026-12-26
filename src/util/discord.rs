use std::sync::Mutex;

use chrono::{DateTime, Utc};
use poise::CreateReply;
use poise::serenity_prelude::{
    self as serenity, ButtonStyle as DiscordButtonStyle, ChannelId, CreateActionRow,
    CreateAttachment, CreateButton, CreateMessage, GuildId, Http, MessageId, ReactionType, UserId,
};

use crate::core::command::{self, Command, Ran};
use crate::core::respond::{ButtonStyle, Channel, Prompt, Respond, Sent, Visibility};
use crate::core::{People, Person, Post};
use crate::db::gym::models::MessageRef;
use crate::{Data, Error};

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

/// Channel effects through the Discord HTTP API.
pub struct HttpIo<'a>(pub &'a Http);

impl Channel for HttpIo<'_> {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    async fn people(&self, guild_id: u64, user_ids: &[u64]) -> People {
        fetch_people(self.0, guild_id, user_ids).await
    }

    async fn send(&self, channel_id: u64, post: Post) -> Result<Sent, Error> {
        let mut message = CreateMessage::new().content(post.content);
        for file in post.files {
            message = message.add_file(CreateAttachment::bytes(file.bytes, file.name));
        }
        let sent = ChannelId::new(channel_id)
            .send_message(self.0, message)
            .await?;
        Ok(Sent {
            message: MessageRef {
                channel_id,
                message_id: sent.id.get(),
            },
            link: sent.link(),
        })
    }

    async fn react(&self, message: MessageRef, emoji: &str) -> Result<(), Error> {
        self.0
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
        let http = HttpIo(self.ctx.http());
        let user_id = self.ctx.author().id.get();
        command::run(
            self,
            &http,
            &http,
            &self.ctx.data().db,
            guild_id,
            user_id,
            command,
        )
        .await
    }

    /// The message of the last response, such as a prompt waiting on its buttons.
    pub async fn message(&self) -> Option<serenity::Message> {
        let handle = self.last.lock().unwrap().take()?;
        handle.message().await.ok().map(|m| m.into_owned())
    }

    async fn send(&self, reply: CreateReply) -> Result<(), Error> {
        let handle = self.ctx.send(reply).await?;
        *self.last.lock().unwrap() = Some(handle);
        Ok(())
    }
}

impl Respond for Interaction<'_> {
    async fn defer(&self, visibility: Visibility) -> Result<(), Error> {
        match visibility {
            Visibility::Public => self.ctx.defer().await?,
            Visibility::Ephemeral => self.ctx.defer_ephemeral().await?,
        }
        Ok(())
    }

    async fn reply(&self, content: String, visibility: Visibility) -> Result<(), Error> {
        let reply = CreateReply::default().content(content);
        self.send(match visibility {
            Visibility::Public => reply,
            Visibility::Ephemeral => reply.ephemeral(true),
        })
        .await
    }

    async fn prompt(&self, prompt: &Prompt) -> Result<(), Error> {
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
        self.send(
            CreateReply::default()
                .content(&prompt.content)
                .ephemeral(true)
                .components(vec![CreateActionRow::Buttons(buttons)]),
        )
        .await
    }

    async fn replied(&self) -> Option<MessageRef> {
        self.message().await.map(|m| MessageRef {
            channel_id: m.channel_id.get(),
            message_id: m.id.get(),
        })
    }
}

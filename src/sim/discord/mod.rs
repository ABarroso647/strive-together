//! A fake of Discord's REST API and gateway for proofs. The real bot reaches it through serenity's
//! HTTP proxy setting and a real gateway connection. It answers the way Discord does, rejects what
//! Discord rejects, and records every rejection, including ones the bot swallows.

mod bot;
mod server;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use poise::serenity_prelude::{ApplicationId, Http, HttpBuilder};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::Instant;

pub use bot::{Loops, ProofBot, attachment, gym_options, settle, string, user};

pub const APPLICATION_ID: u64 = 900_000_000_000_000_001;
pub const BOT_ID: u64 = 900_000_000_000_000_002;
pub const MAX_CONTENT_CHARS: usize = 2000;
pub const MAX_ATTACHMENT_BYTES: usize = 8 * 1024 * 1024;
pub const ACK_DEADLINE: Duration = Duration::from_secs(3);
pub const TOKEN_LIFE: Duration = Duration::from_secs(15 * 60);
const EPHEMERAL: u64 = 1 << 6;
const LINK_PREFIX: &str = "https://discord.com/channels/";

/// Discord permission bits used by the fake's roles.
pub mod permissions {
    pub const ADD_REACTIONS: u64 = 1 << 6;
    pub const ADMINISTRATOR: u64 = 1 << 3;
    pub const VIEW_CHANNEL: u64 = 1 << 10;
    pub const SEND_MESSAGES: u64 = 1 << 11;
    pub const MANAGE_MESSAGES: u64 = 1 << 13;
    pub const EMBED_LINKS: u64 = 1 << 14;
    pub const ATTACH_FILES: u64 = 1 << 15;
    pub const READ_MESSAGE_HISTORY: u64 = 1 << 16;
    pub const USE_APPLICATION_COMMANDS: u64 = 1 << 31;
    pub const MEMBER: u64 = VIEW_CHANNEL
        | SEND_MESSAGES
        | ADD_REACTIONS
        | READ_MESSAGE_HISTORY
        | EMBED_LINKS
        | ATTACH_FILES
        | USE_APPLICATION_COMMANDS;
    pub const BOT: u64 = MEMBER | MANAGE_MESSAGES;
}

/// The guild the fake hosts: one text channel, its members, and the bot's role permissions.
#[derive(Debug, Clone)]
pub struct Guild {
    pub id: u64,
    pub channel_id: u64,
    pub members: BTreeMap<u64, Member>,
    pub bot_permissions: u64,
}

#[derive(Debug, Clone)]
pub struct Member {
    pub name: String,
    pub admin: bool,
}

#[derive(Debug, Clone)]
pub struct Attachment {
    pub filename: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub id: u64,
    pub channel_id: u64,
    pub content: String,
    /// The only user who sees it, for ephemeral messages.
    pub visible_to: Option<u64>,
    pub components: Value,
    pub attachments: Vec<Attachment>,
    /// (emoji, user) pairs, in the order they were added.
    pub reactions: Vec<(String, u64)>,
    /// The interaction token whose webhook owns this message; `None` for channel messages.
    pub token: Option<String>,
    pub deleted: bool,
}

impl Message {
    pub fn ephemeral(&self) -> bool {
        self.visible_to.is_some()
    }

    pub fn reactors(&self, emoji: &str) -> Vec<u64> {
        let mut users: Vec<u64> = self
            .reactions
            .iter()
            .filter(|(e, _)| e == emoji)
            .map(|(_, u)| *u)
            .collect();
        users.sort_unstable();
        users
    }

    /// Button custom ids, row by row.
    pub fn buttons(&self) -> Vec<String> {
        self.components
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|row| row["components"].as_array().cloned().unwrap_or_default())
            .filter_map(|b| b["custom_id"].as_str().map(str::to_string))
            .collect()
    }
}

/// A message link found in content the bot sent: the message it opens, or the dead URL.
#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Live(u64),
    Dead(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Command = 2,
    Component = 3,
    ModalSubmit = 5,
}

struct Interaction {
    id: u64,
    user: u64,
    kind: Kind,
    created: Instant,
    acked: bool,
    deferred: Option<bool>,
    original: Option<u64>,
    filled: bool,
    modal: Option<String>,
    message: Option<u64>,
}

/// A request the bot made, after the fake answered it.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub status: u16,
}

/// A request body: JSON plus any uploaded files.
pub(crate) struct Body {
    pub json: Value,
    pub files: Vec<Attachment>,
}

pub(crate) type Rejection = (u16, &'static str);
type Reply = Result<(u16, Option<Value>), Rejection>;

const UNKNOWN_MESSAGE: Rejection = (404, "Unknown Message");
const MISSING_PERMISSIONS: Rejection = (403, "Missing Permissions");
const TOO_LONG: Rejection = (400, "Must be 2000 or fewer in length");

pub struct State {
    pub guild: Guild,
    pub messages: Vec<Message>,
    pub links: Vec<Link>,
    pub requests: Vec<Request>,
    pub violations: Vec<String>,
    pub ready: bool,
    /// Connections accepted, request heads read and gateway frames sent or received.
    activity: usize,
    interactions: HashMap<String, Interaction>,
    next_id: u64,
    gateway: Option<mpsc::UnboundedSender<(String, Value)>>,
    ws_url: String,
}

impl State {
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn message(&self, id: u64) -> Option<&Message> {
        self.messages.iter().find(|m| m.id == id)
    }

    /// Messages owned by the interaction `token`, oldest first.
    pub fn responses(&self, token: &str) -> Vec<&Message> {
        self.messages
            .iter()
            .filter(|m| m.token.as_deref() == Some(token))
            .collect()
    }

    pub fn channel_messages(&self) -> Vec<&Message> {
        self.messages.iter().filter(|m| m.token.is_none()).collect()
    }

    pub fn modal(&self, token: &str) -> Option<&str> {
        self.interactions.get(token)?.modal.as_deref()
    }

    fn reject(&mut self, method: &str, path: &str, (status, reason): Rejection) {
        self.violations
            .push(format!("{method} {path} rejected: {status} {reason}"));
    }

    /// Interactions older than the acknowledgement deadline that the bot never answered.
    pub fn unanswered(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .interactions
            .values()
            .filter(|i| !i.acked && i.created.elapsed() > ACK_DEADLINE)
            .map(|i| i.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    fn admin_role(&self) -> u64 {
        self.guild.id + 1
    }

    fn bot_role(&self) -> u64 {
        self.guild.id + 2
    }

    fn member_permissions(&self, user: u64) -> u64 {
        match self.guild.members.get(&user) {
            Some(m) if m.admin => permissions::MEMBER | permissions::ADMINISTRATOR,
            Some(_) => permissions::MEMBER,
            None if user == BOT_ID => self.guild.bot_permissions,
            None => 0,
        }
    }

    fn require(&self, permission: u64) -> Result<(), Rejection> {
        let bot = self.guild.bot_permissions;
        if bot & permissions::ADMINISTRATOR != 0 || bot & permission == permission {
            Ok(())
        } else {
            Err(MISSING_PERMISSIONS)
        }
    }

    pub(crate) fn user(&self, id: u64) -> Value {
        let name = self
            .guild
            .members
            .get(&id)
            .map_or("proof-bot", |m| m.name.as_str())
            .to_string();
        json!({
            "id": id.to_string(),
            "username": name,
            "discriminator": "0",
            "global_name": name,
            "avatar": null,
            "bot": id == BOT_ID,
        })
    }

    pub(crate) fn member(&self, id: u64) -> Value {
        let roles: Vec<String> = if id == BOT_ID {
            vec![self.bot_role().to_string()]
        } else if self.guild.members.get(&id).is_some_and(|m| m.admin) {
            vec![self.admin_role().to_string()]
        } else {
            Vec::new()
        };
        json!({
            "user": self.user(id),
            "roles": roles,
            "joined_at": "2026-01-01T00:00:00.000000+00:00",
            "deaf": false,
            "mute": false,
            "flags": 0,
        })
    }

    fn role(id: u64, name: &str, permissions: u64, position: u64) -> Value {
        json!({
            "id": id.to_string(),
            "name": name,
            "color": 0,
            "hoist": false,
            "icon": null,
            "unicode_emoji": null,
            "position": position,
            "colors": { "primary_color": 0, "secondary_color": null, "tertiary_color": null },
            "permissions": permissions.to_string(),
            "managed": false,
            "mentionable": false,
            "flags": 0,
        })
    }

    pub(crate) fn channel(&self) -> Value {
        json!({
            "id": self.guild.channel_id.to_string(),
            "type": 0,
            "guild_id": self.guild.id.to_string(),
            "name": "gym-tracker",
            "position": 0,
            "permission_overwrites": [],
            "nsfw": false,
            "topic": null,
            "last_message_id": null,
            "rate_limit_per_user": 0,
            "parent_id": null,
        })
    }

    pub(crate) fn partial_guild(&self) -> Value {
        let roles = [
            Self::role(self.guild.id, "@everyone", permissions::MEMBER, 0),
            Self::role(self.admin_role(), "admin", permissions::ADMINISTRATOR, 1),
            Self::role(self.bot_role(), "bot", self.guild.bot_permissions, 2),
        ];
        json!({
            "id": self.guild.id.to_string(),
            "name": "proof-guild",
            "icon": null,
            "splash": null,
            "discovery_splash": null,
            "owner_id": "1",
            "afk_channel_id": null,
            "afk_timeout": 300,
            "verification_level": 0,
            "default_message_notifications": 0,
            "explicit_content_filter": 0,
            "roles": roles,
            "emojis": [],
            "features": [],
            "mfa_level": 0,
            "application_id": null,
            "system_channel_id": null,
            "system_channel_flags": 0,
            "rules_channel_id": null,
            "vanity_url_code": null,
            "description": null,
            "banner": null,
            "premium_tier": 0,
            "preferred_locale": "en-US",
            "public_updates_channel_id": null,
            "nsfw_level": 0,
            "premium_progress_bar_enabled": false,
            "stickers": [],
        })
    }

    pub(crate) fn guild_create(&self) -> Value {
        let mut guild = self.partial_guild();
        let members: Vec<Value> = self
            .guild
            .members
            .keys()
            .chain([&BOT_ID])
            .map(|id| self.member(*id))
            .collect();
        let extra = json!({
            "joined_at": "2026-01-01T00:00:00.000000+00:00",
            "large": false,
            "unavailable": false,
            "member_count": members.len(),
            "members": members,
            "channels": [self.channel()],
            "threads": [],
            "presences": [],
            "voice_states": [],
            "stage_instances": [],
            "guild_scheduled_events": [],
        });
        guild
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        guild
    }

    pub(crate) fn message_json(&self, m: &Message) -> Value {
        let attachments: Vec<Value> = m
            .attachments
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let url = format!(
                    "https://cdn.discordapp.com/attachments/{}/{}/{}",
                    m.channel_id, m.id, a.filename
                );
                json!({
                    "id": (m.id + i as u64).to_string(),
                    "filename": a.filename,
                    "size": a.bytes.len(),
                    "url": url,
                    "proxy_url": url,
                })
            })
            .collect();
        json!({
            "id": m.id.to_string(),
            "channel_id": m.channel_id.to_string(),
            "author": self.user(BOT_ID),
            "content": m.content,
            "timestamp": "2026-12-26T12:00:00.000000+00:00",
            "edited_timestamp": null,
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": attachments,
            "embeds": [],
            "pinned": false,
            "type": 0,
            "flags": if m.ephemeral() { EPHEMERAL } else { 0 },
            "components": m.components,
        })
    }

    fn check_links(&mut self, content: &str) {
        for url in content
            .split(|c: char| c.is_whitespace() || c == ')' || c == '>')
            .filter(|word| word.starts_with(LINK_PREFIX))
        {
            let ids: Vec<_> = url[LINK_PREFIX.len()..].split('/').collect();
            let live = match ids.as_slice() {
                [guild, channel, message] if *guild == self.guild.id.to_string() => {
                    let (channel, message) = (channel.parse().ok(), message.parse().ok());
                    self.messages
                        .iter()
                        .find(|m| {
                            Some(m.id) == message
                                && Some(m.channel_id) == channel
                                && !m.ephemeral()
                                && !m.deleted
                        })
                        .map(|m| m.id)
                }
                _ => None,
            };
            let link = match live {
                Some(id) => Link::Live(id),
                None => {
                    self.violations.push(format!("dead message link {url}"));
                    Link::Dead(url.to_string())
                }
            };
            self.links.push(link);
        }
    }

    fn content_fits(data: &Value) -> Result<(), Rejection> {
        let long = data["content"]
            .as_str()
            .is_some_and(|c| c.chars().count() > MAX_CONTENT_CHARS);
        if long { Err(TOO_LONG) } else { Ok(()) }
    }

    fn create(
        &mut self,
        channel_id: u64,
        body: Body,
        visible_to: Option<u64>,
        token: Option<&str>,
    ) -> Result<u64, Rejection> {
        Self::content_fits(&body.json)?;
        let id = self.id();
        let content = body.json["content"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.check_links(&content);
        self.messages.push(Message {
            id,
            channel_id,
            content,
            visible_to,
            components: body.json.get("components").cloned().unwrap_or(json!([])),
            attachments: body.files,
            reactions: Vec::new(),
            token: token.map(str::to_string),
            deleted: false,
        });
        Ok(id)
    }

    fn edit(&mut self, id: u64, data: &Value) -> Result<Value, Rejection> {
        Self::content_fits(data)?;
        if let Some(content) = data["content"].as_str() {
            self.check_links(content);
        }
        let message = self.messages.iter_mut().find(|m| m.id == id).unwrap();
        if let Some(content) = data["content"].as_str() {
            message.content = content.to_string();
        }
        if let Some(components) = data.get("components") {
            message.components = components.clone();
        }
        let message = message.clone();
        Ok(self.message_json(&message))
    }

    /// A message the route may reach: channel routes never reach ephemeral messages, webhook
    /// routes reach only their own interaction's messages.
    fn reachable(&self, id: u64, token: Option<&str>) -> Result<u64, Rejection> {
        self.messages
            .iter()
            .find(|m| m.id == id && !m.deleted)
            .filter(|m| match token {
                None => !m.ephemeral(),
                Some(t) => m.token.as_deref() == Some(t),
            })
            .map(|m| m.id)
            .ok_or(UNKNOWN_MESSAGE)
    }

    /// Fills `resolved` for user (type 6) and attachment (type 11) options, as Discord does.
    fn resolve(&mut self, options: &mut Value, resolved: &mut Value) {
        for option in options.as_array_mut().into_iter().flatten() {
            match option["type"].as_u64() {
                Some(6) => {
                    let id = option["value"].as_str().unwrap_or_default().to_string();
                    let user: u64 = id.parse().unwrap_or(0);
                    resolved["users"][&id] = self.user(user);
                    let mut member = self.member(user);
                    member.as_object_mut().unwrap().remove("user");
                    resolved["members"][&id] = member;
                }
                Some(11) => {
                    let id = self.id().to_string();
                    let filename = option
                        .as_object_mut()
                        .unwrap()
                        .remove("filename")
                        .unwrap_or(json!("image.png"));
                    let url = format!(
                        "https://cdn.discordapp.com/ephemeral-attachments/{}/{id}/{}",
                        self.guild.channel_id,
                        filename.as_str().unwrap_or_default()
                    );
                    resolved["attachments"][&id] = json!({
                        "id": id, "filename": filename, "size": 1024, "url": url, "proxy_url": url,
                        "content_type": "image/png",
                    });
                    option["value"] = json!(id);
                }
                _ => {
                    if let Some(inner) = option.get_mut("options") {
                        self.resolve(inner, resolved);
                    }
                }
            }
        }
    }

    pub(crate) fn emit(&self, kind: &str, data: Value) {
        if let Some(gateway) = &self.gateway {
            let _ = gateway.send((kind.to_string(), data));
        }
    }

    fn reaction_event(&self, message: &Message, user: u64, emoji: &str, added: bool) {
        let mut event = json!({
            "user_id": user.to_string(),
            "channel_id": message.channel_id.to_string(),
            "message_id": message.id.to_string(),
            "guild_id": self.guild.id.to_string(),
            "emoji": { "id": null, "name": emoji },
            "burst": false,
            "type": 0,
        });
        if added {
            event["member"] = self.member(user);
            event["message_author_id"] = json!(BOT_ID.to_string());
        }
        let kind = if added {
            "MESSAGE_REACTION_ADD"
        } else {
            "MESSAGE_REACTION_REMOVE"
        };
        self.emit(kind, event);
    }

    /// Adds or removes `user`'s `emoji` on a channel message and tells the gateway, like Discord.
    fn set_reaction(&mut self, id: u64, user: u64, emoji: &str, added: bool) -> bool {
        let Some(message) = self.messages.iter_mut().find(|m| m.id == id) else {
            return false;
        };
        let key = (emoji.to_string(), user);
        let present = message.reactions.contains(&key);
        if present == added {
            return false;
        }
        if added {
            message.reactions.push(key);
        } else {
            message.reactions.retain(|r| *r != key);
        }
        let message = message.clone();
        self.reaction_event(&message, user, emoji, added);
        true
    }

    pub(crate) fn handle(&mut self, method: &str, path: &str, query: &str, body: Body) -> Reply {
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        match (method, parts.as_slice()) {
            ("GET", ["gateway"]) => Ok((200, Some(json!({ "url": self.ws_url })))),
            ("GET", ["gateway", "bot"]) => Ok((
                200,
                Some(json!({
                    "url": self.ws_url,
                    "shards": 1,
                    "session_start_limit": {
                        "total": 1000, "remaining": 1000, "reset_after": 0, "max_concurrency": 1
                    },
                })),
            )),
            ("GET", ["oauth2", "applications", "@me"]) => Ok((
                200,
                Some(json!({
                    "id": APPLICATION_ID.to_string(),
                    "name": "proof-bot",
                    "icon": null,
                    "description": "",
                    "bot_public": false,
                    "bot_require_code_grant": false,
                    "verify_key": "",
                    "owner": self.user(BOT_ID),
                    "flags": 0,
                })),
            )),
            ("GET", ["guilds", guild]) if *guild == self.guild.id.to_string() => {
                Ok((200, Some(self.partial_guild())))
            }
            ("GET", ["guilds", guild, "members", user]) => {
                let user: u64 = user.parse().unwrap_or(0);
                let known = user == BOT_ID || self.guild.members.contains_key(&user);
                if *guild != self.guild.id.to_string() || !known {
                    return Err((404, "Unknown Member"));
                }
                Ok((200, Some(self.member(user))))
            }
            ("GET", ["channels", channel]) if *channel == self.guild.channel_id.to_string() => {
                Ok((200, Some(self.channel())))
            }
            ("POST", ["interactions", id, token, "callback"]) => self.callback(id, token, body),
            (_, ["webhooks", app, token, rest @ ..]) => {
                if *app != APPLICATION_ID.to_string() {
                    return Err((404, "Unknown Webhook"));
                }
                self.webhook(method, token, rest, body)
            }
            ("POST", ["channels", channel, "messages"]) => {
                if *channel != self.guild.channel_id.to_string() {
                    return Err((404, "Unknown Channel"));
                }
                self.require(permissions::SEND_MESSAGES)?;
                if !body.files.is_empty() {
                    self.require(permissions::ATTACH_FILES)?;
                }
                let id = self.create(self.guild.channel_id, body, None, None)?;
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            (method, ["channels", _, "messages", message]) => {
                let id = self.reachable(message.parse().unwrap_or(0), None)?;
                match method {
                    "GET" => {
                        let message = self.message(id).unwrap().clone();
                        Ok((200, Some(self.message_json(&message))))
                    }
                    "PATCH" => Ok((200, Some(self.edit(id, &body.json)?))),
                    _ => Err((405, "Method Not Allowed")),
                }
            }
            (
                method,
                [
                    "channels",
                    _,
                    "messages",
                    message,
                    "reactions",
                    emoji,
                    rest @ ..,
                ],
            ) => {
                let id = self.reachable(message.parse().unwrap_or(0), None)?;
                let emoji = server::percent_decode(emoji);
                self.reactions(method, id, &emoji, rest, query)
            }
            _ => Err((404, "Unhandled route")),
        }
    }

    fn reactions(
        &mut self,
        method: &str,
        id: u64,
        emoji: &str,
        rest: &[&str],
        query: &str,
    ) -> Reply {
        match (method, rest) {
            ("PUT", ["@me"]) => {
                self.require(permissions::ADD_REACTIONS | permissions::READ_MESSAGE_HISTORY)?;
                self.set_reaction(id, BOT_ID, emoji, true);
                Ok((204, None))
            }
            ("DELETE", ["@me"]) => {
                self.set_reaction(id, BOT_ID, emoji, false);
                Ok((204, None))
            }
            ("DELETE", [user]) => {
                self.require(permissions::MANAGE_MESSAGES)?;
                self.set_reaction(id, user.parse().unwrap_or(0), emoji, false);
                Ok((204, None))
            }
            ("GET", []) => {
                self.require(permissions::READ_MESSAGE_HISTORY)?;
                let param = |name: &str| {
                    query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
                };
                let limit = param("limit").map_or(Ok(25), str::parse::<usize>);
                let limit = limit.ok().filter(|l| (1..=100).contains(l));
                let limit = limit.ok_or((400, "limit must be between 1 and 100"))?;
                let after: u64 = param("after").and_then(|a| a.parse().ok()).unwrap_or(0);
                let users: Vec<Value> = self
                    .message(id)
                    .unwrap()
                    .reactors(emoji)
                    .into_iter()
                    .filter(|u| *u > after)
                    .take(limit)
                    .map(|u| self.user(u))
                    .collect();
                Ok((200, Some(Value::Array(users))))
            }
            _ => Err((404, "Unhandled route")),
        }
    }

    fn callback(&mut self, id: &str, token: &str, body: Body) -> Reply {
        let Some(interaction) = self.interactions.get(token) else {
            return Err((404, "Unknown interaction"));
        };
        if interaction.id.to_string() != id {
            return Err((404, "Unknown interaction"));
        }
        if interaction.acked {
            return Err((400, "Interaction has already been acknowledged"));
        }
        if interaction.created.elapsed() > ACK_DEADLINE {
            return Err((404, "Unknown interaction"));
        }
        let (kind, user, message) = (interaction.kind, interaction.user, interaction.message);
        let response = body.json["type"].as_u64().unwrap_or(0);
        // Modal submits are acknowledged with type 6 in the owner's real server; Discord accepts it.
        let allowed: &[u64] = match kind {
            Kind::Command => &[4, 5, 9],
            Kind::Component => &[4, 5, 6, 7, 9],
            Kind::ModalSubmit => &[4, 5, 6, 7],
        };
        if !allowed.contains(&response) {
            return Err((
                400,
                "Interaction response type is invalid for this interaction",
            ));
        }
        let data = &body.json["data"];
        Self::content_fits(data)?;
        let visible_to = (data["flags"].as_u64().unwrap_or(0) & EPHEMERAL != 0).then_some(user);
        let channel = self.guild.channel_id;
        let mut original = None;
        let mut deferred = None;
        let mut modal = None;
        match response {
            4 => {
                let body = Body {
                    json: data.clone(),
                    files: body.files,
                };
                original = Some(self.create(channel, body, visible_to, Some(token))?);
            }
            5 => {
                let placeholder = Body {
                    json: json!({ "content": "" }),
                    files: Vec::new(),
                };
                original = Some(self.create(channel, placeholder, visible_to, Some(token))?);
                deferred = Some(visible_to.is_some());
            }
            7 => {
                if let Some(message) = message {
                    self.edit(message, data)?;
                }
            }
            9 => modal = data["custom_id"].as_str().map(str::to_string),
            _ => {}
        }
        let interaction = self.interactions.get_mut(token).unwrap();
        interaction.acked = true;
        interaction.original = original;
        interaction.filled = response == 4;
        interaction.deferred = deferred;
        interaction.modal = modal;
        Ok((204, None))
    }

    fn webhook(&mut self, method: &str, token: &str, rest: &[&str], body: Body) -> Reply {
        let interaction = self
            .interactions
            .get(token)
            .ok_or((404, "Unknown Webhook"))?;
        if interaction.created.elapsed() > TOKEN_LIFE {
            return Err((401, "Invalid Webhook Token"));
        }
        if !interaction.acked {
            return Err((404, "Unknown Webhook"));
        }
        let (original, deferred, filled, user) = (
            interaction.original,
            interaction.deferred,
            interaction.filled,
            interaction.user,
        );
        let target = match rest {
            ["messages", "@original"] => Some(original.ok_or(UNKNOWN_MESSAGE)?),
            ["messages", id] => Some(id.parse().unwrap_or(0)),
            [] => None,
            _ => return Err((404, "Unhandled route")),
        };
        match (method, target) {
            ("POST", None) => {
                let id = match (deferred, filled, original) {
                    (Some(_), false, Some(original)) => {
                        self.edit(original, &body.json)?;
                        let message = self.messages.iter_mut().find(|m| m.id == original).unwrap();
                        message.attachments = body.files;
                        self.interactions.get_mut(token).unwrap().filled = true;
                        original
                    }
                    _ => {
                        let flags = body.json["flags"].as_u64().unwrap_or(0);
                        let visible_to = (flags & EPHEMERAL != 0).then_some(user);
                        let channel = self.guild.channel_id;
                        self.create(channel, body, visible_to, Some(token))?
                    }
                };
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            ("GET", Some(id)) => {
                let id = self.reachable(id, Some(token))?;
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            ("PATCH", Some(id)) => {
                let id = self.reachable(id, Some(token))?;
                Ok((200, Some(self.edit(id, &body.json)?)))
            }
            ("DELETE", Some(id)) => {
                let id = self.reachable(id, Some(token))?;
                self.messages
                    .iter_mut()
                    .find(|m| m.id == id)
                    .unwrap()
                    .deleted = true;
                Ok((204, None))
            }
            _ => Err((405, "Method Not Allowed")),
        }
    }
}

/// The fake. Its servers run as tasks on the runtime that started it.
pub struct FakeDiscord {
    state: Arc<Mutex<State>>,
    rest_url: String,
}

impl FakeDiscord {
    pub async fn start(guild: Guild) -> Self {
        let rest = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rest_url = format!("http://{}", rest.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            guild,
            messages: Vec::new(),
            links: Vec::new(),
            requests: Vec::new(),
            violations: Vec::new(),
            ready: false,
            activity: 0,
            interactions: HashMap::new(),
            next_id: 800_000_000_000_000_000,
            gateway: None,
            ws_url: format!("ws://{}", gateway.local_addr().unwrap()),
        }));
        tokio::spawn(server::serve_rest(rest, state.clone()));
        tokio::spawn(server::serve_gateway(gateway, state.clone()));
        Self { state, rest_url }
    }

    /// The bot's real HTTP client, sent to this fake instead of discord.com. It opens a connection per
    /// request: reusing pooled connections lets a paused tokio clock jump while a request waits.
    pub fn http(&self) -> Http {
        let client = reqwest::Client::builder()
            .pool_max_idle_per_host(0)
            .build()
            .unwrap();
        HttpBuilder::new("proof-token")
            .client(client)
            .proxy(&self.rest_url)
            .ratelimiter_disabled(true)
            .application_id(ApplicationId::new(APPLICATION_ID))
            .build()
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Grows with everything the bot does to Discord, so waiting can see it work.
    pub fn progress(&self) -> usize {
        let state = self.state();
        state.requests.len() + state.activity
    }

    /// Every rule the bot broke so far, including interactions it never acknowledged.
    pub fn violations(&self) -> Vec<String> {
        let state = self.state();
        let unanswered = state
            .unanswered()
            .into_iter()
            .map(|id| format!("interaction {id} was never acknowledged"));
        state.violations.iter().cloned().chain(unanswered).collect()
    }

    fn dispatch(&self, kind: Kind, user: u64, data: Value, message: Option<u64>) -> String {
        let mut state = self.state();
        let id = state.id();
        let token = format!("token-{id}");
        let (guild, channel) = (state.guild.id, state.guild.channel_id);
        let mut member = state.member(user);
        member["permissions"] = json!(state.member_permissions(user).to_string());
        let mut event = json!({
            "id": id.to_string(),
            "application_id": APPLICATION_ID.to_string(),
            "type": kind as u8,
            "token": token,
            "version": 1,
            "guild_id": guild.to_string(),
            "channel_id": channel.to_string(),
            "member": member,
            "data": data,
            "locale": "en-US",
            "guild_locale": "en-US",
            "app_permissions": state.guild.bot_permissions.to_string(),
            "entitlements": [],
            "authorizing_integration_owners": {},
            "context": 0,
            "attachment_size_limit": MAX_ATTACHMENT_BYTES,
        });
        if let Some(message) = message.and_then(|id| state.message(id)) {
            event["message"] = state.message_json(message);
        }
        state.interactions.insert(
            token.clone(),
            Interaction {
                id,
                user,
                kind,
                created: Instant::now(),
                acked: false,
                deferred: None,
                original: None,
                filled: false,
                modal: None,
                message,
            },
        );
        state.emit("INTERACTION_CREATE", event);
        token
    }

    /// `user` runs `/gym …`; `options` are the `gym` command's options. Returns its token.
    pub fn gym(&self, user: u64, mut options: Value) -> String {
        let mut resolved = json!({ "users": {}, "members": {}, "attachments": {} });
        self.state().resolve(&mut options, &mut resolved);
        let data = json!({
            "id": "1", "name": "gym", "type": 1, "options": options, "resolved": resolved,
        });
        self.dispatch(Kind::Command, user, data, None)
    }

    /// `user` submits the modal the bot opened for `token`, with `fields` as (custom_id, value).
    pub fn submit_modal(&self, user: u64, token: &str, fields: &[(&str, &str)]) -> String {
        let custom_id = self
            .state()
            .modal(token)
            .expect("a modal is open")
            .to_string();
        let rows: Vec<_> = fields
            .iter()
            .map(|(id, value)| {
                json!({ "type": 1, "components": [{ "type": 4, "custom_id": id, "value": value }] })
            })
            .collect();
        let data = json!({ "custom_id": custom_id, "components": rows });
        self.dispatch(Kind::ModalSubmit, user, data, None)
    }

    /// `user` clicks the button `custom_id` on `message`; panics if they couldn't see or click it.
    pub fn click(&self, user: u64, message: u64, custom_id: &str) -> String {
        {
            let state = self.state();
            let shown = state.message(message).expect("the message exists");
            assert!(!shown.deleted, "message {message} was deleted");
            assert!(
                shown.visible_to.is_none_or(|u| u == user),
                "user {user} can't see message {message}"
            );
            assert!(
                shown.buttons().iter().any(|b| b == custom_id),
                "message {message} has no button {custom_id}"
            );
        }
        self.forge_click(user, message, custom_id)
    }

    /// A click Discord would never deliver (e.g. on someone else's ephemeral prompt), to prove the
    /// bot ignores it.
    pub fn forge_click(&self, user: u64, message: u64, custom_id: &str) -> String {
        let data = json!({ "custom_id": custom_id, "component_type": 2 });
        self.dispatch(Kind::Component, user, data, Some(message))
    }

    /// `user` adds `emoji` to a channel message.
    pub fn react(&self, user: u64, message: u64, emoji: &str) {
        assert!(self.state().set_reaction(message, user, emoji, true));
    }

    /// `user` removes their `emoji` from a channel message.
    pub fn unreact(&self, user: u64, message: u64, emoji: &str) {
        assert!(self.state().set_reaction(message, user, emoji, false));
    }
}

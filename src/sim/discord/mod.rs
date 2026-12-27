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

pub use bot::{Loops, ProofBot, attachment, boolean, gym_options, settle, string, user};

pub const APPLICATION_ID: u64 = 900_000_000_000_000_001;
pub const BOT_ID: u64 = 900_000_000_000_000_002;
pub const MAX_CONTENT_CHARS: usize = 2000;
pub const MAX_CHOICES: usize = 25;
/// Discord's upload limits without boosts: 20 MiB per file, 25 MiB per request.
pub const DEFAULT_UPLOADS: Uploads = Uploads {
    per_file: 20 * 1024 * 1024,
    per_request: 25 * 1024 * 1024,
};
pub const ACK_DEADLINE: Duration = Duration::from_secs(3);
pub const TOKEN_LIFE: Duration = Duration::from_secs(15 * 60);
const EPHEMERAL: u64 = 1 << 6;
const LINK_PREFIX: &str = "https://discord.com/channels/";
/// DM channel ids are derived from the user's id.
const DM_CHANNEL_BASE: u64 = 700_000_000_000_000_000;
const CDN_PREFIXES: [&str; 2] = [
    "https://cdn.discordapp.com/",
    "https://media.discordapp.net/",
];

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

/// Virtual time each call to Discord costs the bot. Every REST call and CDN download made while an
/// interaction waits for its answer counts against that interaction's 3 s window, as real network
/// round trips do.
#[derive(Debug, Clone, Copy)]
pub struct Latency {
    pub per_call: Duration,
    /// Transfer time per MiB sent or received.
    pub per_mib: Duration,
}

/// Around 100 ms a round trip and 10 MiB/s.
pub const DEFAULT_LATENCY: Latency = Latency {
    per_call: Duration::from_millis(100),
    per_mib: Duration::from_millis(100),
};

impl Latency {
    pub fn cost(&self, bytes: usize) -> Duration {
        self.per_call + self.per_mib.mul_f64(bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Upload limits in bytes; boosted servers raise them.
#[derive(Debug, Clone, Copy)]
pub struct Uploads {
    pub per_file: usize,
    pub per_request: usize,
}

/// The guild the fake hosts: the bot's channel and other text channels, its members, the bot's
/// role permissions, the upload limits, and messages sent before the fake started.
#[derive(Debug, Clone)]
pub struct Guild {
    pub id: u64,
    pub channel_id: u64,
    pub other_channels: Vec<u64>,
    pub members: BTreeMap<u64, Member>,
    pub bot_permissions: u64,
    pub uploads: Uploads,
    pub latency: Latency,
    /// (channel, message) ids of messages that already exist.
    pub history: Vec<(u64, u64)>,
}

impl Guild {
    /// A guild with only the bot's channel, the bot's usual permissions and default upload limits.
    pub fn new(id: u64, channel_id: u64, members: BTreeMap<u64, Member>) -> Self {
        Self {
            id,
            channel_id,
            other_channels: Vec::new(),
            members,
            bot_permissions: permissions::BOT,
            uploads: DEFAULT_UPLOADS,
            latency: DEFAULT_LATENCY,
            history: Vec::new(),
        }
    }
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
    pub embeds: Vec<Value>,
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
    Autocomplete = 4,
    ModalSubmit = 5,
}

/// How far an interaction got, as Discord tracks its lifecycle.
#[derive(Debug, Clone)]
enum Stage {
    /// No initial response has been sent.
    Pending,
    /// Answered; `original` is the message created (types 4 and 5), or `None` when the answer only
    /// acknowledged or edited the clicked message (types 6 and 7).
    Replied { original: Option<u64> },
    /// Deferred; `original` is the placeholder message, filled by the first followup or a
    /// PATCH @original.
    Deferred { original: u64, filled: bool },
    /// Opened a modal with this custom id.
    Modal { custom_id: String },
    /// Answered an autocomplete with these choices.
    Choices(Vec<Value>),
}

struct Interaction {
    id: u64,
    user: u64,
    channel: u64,
    kind: Kind,
    created: Instant,
    /// Network time the bot spent while this interaction waited for its answer.
    spent: Duration,
    stage: Stage,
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
const UNKNOWN_CHANNEL: Rejection = (404, "Unknown Channel");
const MISSING_PERMISSIONS: Rejection = (403, "Missing Permissions");
const TOO_LONG: Rejection = (400, "Must be 2000 or fewer in length");
const EMPTY: Rejection = (400, "Cannot send an empty message (50006)");
const EMBED_LIMITS: Rejection = (400, "Invalid Form Body: embed over its limits");
const COMPONENT_LIMITS: Rejection = (400, "Invalid Form Body: component over its limits");
const TOO_MANY_CHOICES: Rejection = (400, "Invalid Form Body: more than 25 choices");
const INVALID_BODY: Rejection = (400, "Invalid Form Body");

fn chars(value: &Value) -> usize {
    value.as_str().map_or(0, |s| s.chars().count())
}

fn within(value: &Value, range: std::ops::RangeInclusive<usize>) -> bool {
    range.contains(&chars(value))
}

/// Discord's embed limits: at most 10 embeds; title 256, description 4096, 25 fields with names
/// 1–256 and values 1–1024, footer 2048, author 256; 6000 characters across all embeds.
fn embeds_fit(embeds: &[Value]) -> bool {
    let mut total = 0;
    let each = embeds.iter().all(|e| {
        let fields = e["fields"].as_array().map_or(&[][..], Vec::as_slice);
        total += chars(&e["title"])
            + chars(&e["description"])
            + chars(&e["footer"]["text"])
            + chars(&e["author"]["name"])
            + fields
                .iter()
                .map(|f| chars(&f["name"]) + chars(&f["value"]))
                .sum::<usize>();
        chars(&e["title"]) <= 256
            && chars(&e["description"]) <= 4096
            && chars(&e["footer"]["text"]) <= 2048
            && chars(&e["author"]["name"]) <= 256
            && fields.len() <= 25
            && fields
                .iter()
                .all(|f| within(&f["name"], 1..=256) && within(&f["value"], 1..=1024))
    });
    embeds.len() <= 10 && each && total <= 6000
}

/// Discord's component limits: custom ids 1–100, button labels 80, select placeholders 150, text
/// input labels 45 and placeholders 100.
fn components_fit(rows: &Value) -> bool {
    rows.as_array().into_iter().flatten().all(|row| {
        row["components"].as_array().into_iter().flatten().all(|c| {
            let link = c["type"] == 2 && c["style"] == 5;
            let id = link || within(&c["custom_id"], 1..=100);
            id && match c["type"].as_u64() {
                Some(2) => chars(&c["label"]) <= 80,
                Some(4) => within(&c["label"], 1..=45) && chars(&c["placeholder"]) <= 100,
                _ => chars(&c["placeholder"]) <= 150,
            }
        })
    })
}

/// A message body's content, embeds and components within Discord's limits.
fn fits(data: &Value) -> Result<(), Rejection> {
    if chars(&data["content"]) > MAX_CONTENT_CHARS {
        return Err(TOO_LONG);
    }
    let embeds = data["embeds"].as_array().map_or(&[][..], Vec::as_slice);
    if !embeds_fit(embeds) {
        return Err(EMBED_LIMITS);
    }
    if !components_fit(&data["components"]) {
        return Err(COMPONENT_LIMITS);
    }
    Ok(())
}

fn non_empty(value: &Value) -> bool {
    value.as_array().is_some_and(|a| !a.is_empty())
}

pub struct State {
    pub guild: Guild,
    pub messages: Vec<Message>,
    pub links: Vec<Link>,
    pub requests: Vec<Request>,
    pub violations: Vec<String>,
    pub ready: bool,
    /// Global application commands as last registered.
    pub global_commands: Vec<Value>,
    /// Guild application commands as last registered, by guild.
    pub guild_commands: BTreeMap<u64, Vec<Value>>,
    /// Connections accepted, request heads read and gateway frames sent or received.
    activity: usize,
    interactions: HashMap<String, Interaction>,
    next_id: u64,
    gateway: Option<mpsc::UnboundedSender<(String, Value)>>,
    ws_url: String,
    rest_url: String,
    /// CDN paths (`attachments/{channel}/{message}/{file}`) whose files no longer exist.
    gone: Vec<String>,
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
        match &self.interactions.get(token)?.stage {
            Stage::Modal { custom_id } => Some(custom_id),
            _ => None,
        }
    }

    /// The autocomplete choices the bot answered `token` with.
    pub fn choices(&self, token: &str) -> Option<&[Value]> {
        match &self.interactions.get(token)?.stage {
            Stage::Choices(choices) => Some(choices),
            _ => None,
        }
    }

    /// The bot's channel, then the other text channels.
    pub fn channels(&self) -> impl Iterator<Item = u64> + '_ {
        std::iter::once(self.guild.channel_id).chain(self.guild.other_channels.iter().copied())
    }

    fn known_channel(&self, channel: &str) -> Result<u64, Rejection> {
        let id: u64 = channel.parse().unwrap_or(0);
        self.channels()
            .any(|c| c == id)
            .then_some(id)
            .ok_or(UNKNOWN_CHANNEL)
    }

    /// Charges a call that moved `bytes` to every interaction still waiting for its answer.
    pub(crate) fn charge(&mut self, bytes: usize) {
        let cost = self.guild.latency.cost(bytes);
        for waiting in self
            .interactions
            .values_mut()
            .filter(|i| matches!(i.stage, Stage::Pending))
        {
            waiting.spent += cost;
        }
    }

    fn reject(&mut self, method: &str, path: &str, (status, reason): Rejection) {
        self.violations
            .push(format!("{method} {path} rejected: {status} {reason}"));
    }

    fn interaction_ids(&self, pick: impl Fn(&Interaction) -> bool) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .interactions
            .values()
            .filter(|i| pick(i))
            .map(|i| i.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Interactions the bot has not acknowledged (yet): once it waits, Discord shows the user "The
    /// application did not respond".
    pub fn unanswered(&self) -> Vec<u64> {
        self.interaction_ids(|i| matches!(i.stage, Stage::Pending))
    }

    /// Deferred interactions whose "thinking…" placeholder the bot never replaced.
    pub fn unfilled(&self) -> Vec<u64> {
        self.interaction_ids(|i| matches!(i.stage, Stage::Deferred { filled: false, .. }))
    }

    /// Marks the deferred placeholder of interaction `token` as filled.
    fn fill_deferred(&mut self, token: &str) {
        if let Some(interaction) = self.interactions.get_mut(token)
            && let Stage::Deferred { filled, .. } = &mut interaction.stage
        {
            *filled = true;
        }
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

    pub(crate) fn channel(&self, id: u64) -> Value {
        let name = if id == self.guild.channel_id {
            "gym-tracker".to_string()
        } else {
            format!("general-{id}")
        };
        json!({
            "id": id.to_string(),
            "type": 0,
            "guild_id": self.guild.id.to_string(),
            "name": name,
            "position": 0,
            "permission_overwrites": [],
            "nsfw": false,
            "topic": null,
            "last_message_id": null,
            "rate_limit_per_user": 0,
            "parent_id": null,
        })
    }

    fn roles(&self) -> [Value; 3] {
        [
            Self::role(self.guild.id, "@everyone", permissions::MEMBER, 0),
            Self::role(self.admin_role(), "admin", permissions::ADMINISTRATOR, 1),
            Self::role(self.bot_role(), "bot", self.guild.bot_permissions, 2),
        ]
    }

    pub(crate) fn partial_guild(&self) -> Value {
        let roles = self.roles();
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

    /// Without the presences intent, GUILD_CREATE lists only the bot (and voice users) as members.
    pub(crate) fn guild_create(&self) -> Value {
        let mut guild = self.partial_guild();
        let channels: Vec<Value> = self.channels().map(|c| self.channel(c)).collect();
        let extra = json!({
            "joined_at": "2026-01-01T00:00:00.000000+00:00",
            "large": false,
            "unavailable": false,
            "member_count": self.guild.members.len() + 1,
            "members": [self.member(BOT_ID)],
            "channels": channels,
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
            "embeds": m.embeds,
            "pinned": false,
            "type": 0,
            "flags": if m.ephemeral() { EPHEMERAL } else { 0 },
            "components": m.components,
        })
    }

    fn check_links(&mut self, content: &str) {
        for url in content
            .split(|c: char| c.is_whitespace() || "()<>".contains(c))
            .filter(|word| word.starts_with(LINK_PREFIX))
            .map(|word| word.trim_end_matches(|c: char| ".,;:!?*_~|'\"".contains(c)))
        {
            let ids: Vec<_> = url[LINK_PREFIX.len()..].split('/').collect();
            let live = match ids.as_slice() {
                [guild, channel, message] if *guild == self.guild.id.to_string() => {
                    let (channel, message): (u64, u64) =
                        (channel.parse().unwrap_or(0), message.parse().unwrap_or(0));
                    let sent = self.messages.iter().any(|m| {
                        m.id == message && m.channel_id == channel && !m.ephemeral() && !m.deleted
                    });
                    (sent || self.guild.history.contains(&(channel, message))).then_some(message)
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

    /// Stores a message without checking it, as Discord does for its own placeholders.
    fn insert(
        &mut self,
        channel_id: u64,
        body: Body,
        visible_to: Option<u64>,
        token: Option<&str>,
    ) -> u64 {
        let id = self.id();
        let content = body.json["content"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.check_links(&content);
        let embeds = body.json["embeds"].as_array().cloned().unwrap_or_default();
        self.messages.push(Message {
            id,
            channel_id,
            content,
            visible_to,
            components: body.json.get("components").cloned().unwrap_or(json!([])),
            embeds,
            attachments: body.files,
            reactions: Vec::new(),
            token: token.map(str::to_string),
            deleted: false,
        });
        id
    }

    fn create(
        &mut self,
        channel_id: u64,
        body: Body,
        visible_to: Option<u64>,
        token: Option<&str>,
    ) -> Result<u64, Rejection> {
        fits(&body.json)?;
        let json = &body.json;
        let something = chars(&json["content"]) > 0
            || non_empty(&json["embeds"])
            || non_empty(&json["components"])
            || !body.files.is_empty()
            || json.get("poll").is_some()
            || non_empty(&json["sticker_ids"]);
        if !something {
            return Err(EMPTY);
        }
        Ok(self.insert(channel_id, body, visible_to, token))
    }

    /// Applies an edit; new files replace the attachments. Rejects an edit that leaves the message
    /// with nothing to show.
    fn edit(&mut self, id: u64, body: Body) -> Result<Value, Rejection> {
        let data = &body.json;
        fits(data)?;
        let mut message = self.message(id).unwrap().clone();
        if let Some(content) = data["content"].as_str() {
            message.content = content.to_string();
        }
        if let Some(components) = data.get("components") {
            message.components = components.clone();
        }
        if let Some(embeds) = data["embeds"].as_array() {
            message.embeds = embeds.clone();
        }
        if !body.files.is_empty() {
            message.attachments = body.files;
        }
        let something = !message.content.is_empty()
            || !message.embeds.is_empty()
            || non_empty(&message.components)
            || !message.attachments.is_empty();
        if !something {
            return Err(EMPTY);
        }
        if let Some(content) = data["content"].as_str() {
            self.check_links(content);
        }
        let json = self.message_json(&message);
        *self.messages.iter_mut().find(|m| m.id == id).unwrap() = message;
        Ok(json)
    }

    /// A message a channel route reaches: in that channel, and never an ephemeral one.
    fn channel_message(&self, channel: &str, id: &str) -> Result<u64, Rejection> {
        let channel = self.known_channel(channel)?;
        let id: u64 = id.parse().unwrap_or(0);
        self.messages
            .iter()
            .find(|m| m.id == id && !m.deleted && m.channel_id == channel && !m.ephemeral())
            .map(|m| m.id)
            .ok_or(UNKNOWN_MESSAGE)
    }

    /// A message a webhook route reaches: one its interaction sent, or the message a clicked
    /// component sits on.
    fn webhook_message(&self, id: u64, token: &str) -> Result<u64, Rejection> {
        let parent = self.interactions.get(token).and_then(|i| i.message);
        self.messages
            .iter()
            .find(|m| m.id == id && !m.deleted)
            .filter(|m| m.token.as_deref() == Some(token) || Some(m.id) == parent)
            .map(|m| m.id)
            .ok_or(UNKNOWN_MESSAGE)
    }

    fn resolve_user(&self, id: &str, resolved: &mut Value) {
        let user: u64 = id.parse().unwrap_or(0);
        resolved["users"][id] = self.user(user);
        let mut member = self.member(user);
        member.as_object_mut().unwrap().remove("user");
        resolved["members"][id] = member;
    }

    /// Fills `resolved` for user (6), role (8), mentionable (9) and attachment (11) options, as
    /// Discord does.
    fn resolve(&mut self, options: &mut Value, resolved: &mut Value) {
        for option in options.as_array_mut().into_iter().flatten() {
            let id = option["value"].as_str().unwrap_or_default().to_string();
            let role = self.roles().into_iter().find(|r| r["id"] == id);
            match (option["type"].as_u64(), role) {
                (Some(6), _) | (Some(9), None) => self.resolve_user(&id, resolved),
                (Some(8 | 9), Some(role)) => resolved["roles"][&id] = role,
                (Some(11), _) => {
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

    /// The CDN path of a Discord attachment URL, without its query.
    fn cdn_path(url: &str) -> Option<&str> {
        let path = CDN_PREFIXES.iter().find_map(|p| url.strip_prefix(p))?;
        Some(path.split('?').next().unwrap_or(path))
    }

    /// Refresh Attachment URLs: signs each Discord CDN URL anew; the signed URLs point at the
    /// fake's CDN.
    fn refresh_urls(&self, body: &Value) -> Reply {
        let urls = body["attachment_urls"].as_array().ok_or(INVALID_BODY)?;
        let refreshed: Vec<Value> = urls
            .iter()
            .filter_map(|u| {
                let url = u.as_str()?;
                let path = Self::cdn_path(url)?;
                let fresh = format!("{}/cdn/{path}?ex=1&is=1&hm=proof", self.rest_url);
                Some(json!({ "original": url, "refreshed": fresh }))
            })
            .collect();
        Ok((200, Some(json!({ "refreshed_urls": refreshed }))))
    }

    /// A CDN download: a small PNG for any attachment still there, 404 for one that is gone.
    pub(crate) fn cdn(&self, path: &str) -> (u16, Vec<u8>) {
        let path = path.trim_start_matches("/cdn/");
        if self.gone.iter().any(|g| g == path) {
            return (404, Vec::new());
        }
        let photo = image::RgbImage::from_pixel(32, 32, image::Rgb([200, 80, 40]));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(photo)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        (200, png.into_inner())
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
            ("GET", ["channels", channel]) => {
                let channel = self.known_channel(channel)?;
                Ok((200, Some(self.channel(channel))))
            }
            ("PUT", ["applications", app, "commands"]) if *app == APPLICATION_ID.to_string() => {
                self.put_commands(None, body.json)
            }
            ("PUT", ["applications", app, "guilds", guild, "commands"])
                if *app == APPLICATION_ID.to_string() && *guild == self.guild.id.to_string() =>
            {
                self.put_commands(Some(self.guild.id), body.json)
            }
            ("POST", ["interactions", id, token, "callback"]) => self.callback(id, token, body),
            ("POST", ["attachments", "refresh-urls"]) => self.refresh_urls(&body.json),
            (_, ["webhooks", app, token, rest @ ..]) => {
                if *app != APPLICATION_ID.to_string() {
                    return Err((404, "Unknown Webhook"));
                }
                self.webhook(method, token, rest, body)
            }
            ("POST", ["channels", channel, "messages"]) => {
                let channel = self.known_channel(channel)?;
                self.require(permissions::SEND_MESSAGES)?;
                if !body.files.is_empty() {
                    self.require(permissions::ATTACH_FILES)?;
                }
                let id = self.create(channel, body, None, None)?;
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            (method, ["channels", channel, "messages", message]) => {
                let id = self.channel_message(channel, message)?;
                match method {
                    "GET" => {
                        let message = self.message(id).unwrap().clone();
                        Ok((200, Some(self.message_json(&message))))
                    }
                    "PATCH" => Ok((200, Some(self.edit(id, body)?))),
                    _ => Err((405, "Method Not Allowed")),
                }
            }
            (
                method,
                [
                    "channels",
                    channel,
                    "messages",
                    message,
                    "reactions",
                    emoji,
                    rest @ ..,
                ],
            ) => {
                let id = self.channel_message(channel, message)?;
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
                let first = self.message(id).unwrap().reactors(emoji).is_empty();
                let add = if first { permissions::ADD_REACTIONS } else { 0 };
                self.require(add | permissions::READ_MESSAGE_HISTORY)?;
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

    /// PUT of application commands: validates the payload against Discord's limits and stores it.
    /// Returns the registered commands, each with an id.
    fn put_commands(&mut self, guild: Option<u64>, payload: Value) -> Reply {
        let commands = payload.as_array().cloned().ok_or(INVALID_BODY)?;
        let (_, problems) = crate::commands::registration_problems(&commands);
        if !problems.is_empty() {
            return Err(INVALID_BODY);
        }
        let mut registered = Vec::with_capacity(commands.len());
        for mut command in commands {
            command["id"] = json!(self.id().to_string());
            command["application_id"] = json!(APPLICATION_ID.to_string());
            command["version"] = json!("1");
            if command.get("type").is_none() {
                command["type"] = json!(1);
            }
            registered.push(command);
        }
        match guild {
            Some(guild) => {
                self.guild_commands.insert(guild, registered.clone());
            }
            None => self.global_commands = registered.clone(),
        }
        Ok((200, Some(Value::Array(registered))))
    }

    fn callback(&mut self, id: &str, token: &str, body: Body) -> Reply {
        let Some(interaction) = self.interactions.get(token) else {
            return Err((404, "Unknown interaction"));
        };
        if interaction.id.to_string() != id {
            return Err((404, "Unknown interaction"));
        }
        if !matches!(interaction.stage, Stage::Pending) {
            return Err((400, "Interaction has already been acknowledged"));
        }
        if interaction.created.elapsed() + interaction.spent > ACK_DEADLINE {
            return Err((404, "Unknown interaction"));
        }
        let (kind, user, message, channel) = (
            interaction.kind,
            interaction.user,
            interaction.message,
            interaction.channel,
        );
        let response = body.json["type"].as_u64().unwrap_or(0);
        // Modal submits are acknowledged with type 6 in the owner's real server; Discord accepts it.
        let allowed: &[u64] = match kind {
            Kind::Command => &[4, 5, 9],
            Kind::Component => &[4, 5, 6, 7, 9],
            Kind::Autocomplete => &[8],
            Kind::ModalSubmit => &[4, 5, 6, 7],
        };
        if !allowed.contains(&response) {
            return Err((
                400,
                "Interaction response type is invalid for this interaction",
            ));
        }
        let data = body.json["data"].clone();
        let visible_to = (data["flags"].as_u64().unwrap_or(0) & EPHEMERAL != 0).then_some(user);
        let stage = match response {
            4 => {
                let body = Body {
                    json: data,
                    files: body.files,
                };
                let original = self.create(channel, body, visible_to, Some(token))?;
                Stage::Replied {
                    original: Some(original),
                }
            }
            5 => {
                let placeholder = Body {
                    json: json!({ "content": "" }),
                    files: Vec::new(),
                };
                let original = self.insert(channel, placeholder, visible_to, Some(token));
                Stage::Deferred {
                    original,
                    filled: false,
                }
            }
            7 => {
                if let Some(message) = message {
                    let body = Body {
                        json: data,
                        files: body.files,
                    };
                    self.edit(message, body)?;
                }
                Stage::Replied { original: None }
            }
            8 => {
                let offered = data["choices"].as_array().cloned().unwrap_or_default();
                if offered.len() > MAX_CHOICES {
                    return Err(TOO_MANY_CHOICES);
                }
                Stage::Choices(offered)
            }
            9 => {
                let row = json!([{ "type": 1, "components": data["components"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .flat_map(|row| row["components"].as_array().cloned().unwrap_or_default())
                    .collect::<Vec<_>>() }]);
                let titled = within(&data["title"], 1..=45);
                if !titled || !within(&data["custom_id"], 1..=100) || !components_fit(&row) {
                    return Err(COMPONENT_LIMITS);
                }
                Stage::Modal {
                    custom_id: data["custom_id"].as_str().unwrap_or_default().to_string(),
                }
            }
            _ => Stage::Replied { original: None },
        };
        self.interactions.get_mut(token).unwrap().stage = stage;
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
        if matches!(interaction.stage, Stage::Pending) {
            return Err((404, "Unknown Webhook"));
        }
        let stage = interaction.stage.clone();
        let (user, channel, message) = (interaction.user, interaction.channel, interaction.message);
        let target = match rest {
            ["messages", "@original"] => Some(match stage {
                Stage::Replied { original: Some(id) } => id,
                Stage::Replied { original: None } => message.ok_or(UNKNOWN_MESSAGE)?,
                Stage::Deferred { original, .. } => original,
                Stage::Modal { .. } | Stage::Choices(_) | Stage::Pending => {
                    return Err(UNKNOWN_MESSAGE);
                }
            }),
            ["messages", id] => Some(id.parse().unwrap_or(0)),
            [] => None,
            _ => return Err((404, "Unhandled route")),
        };
        match (method, target) {
            ("POST", None) => {
                let id = match stage {
                    Stage::Deferred {
                        original,
                        filled: false,
                    } => {
                        self.edit(original, body)?;
                        self.fill_deferred(token);
                        original
                    }
                    _ => {
                        let flags = body.json["flags"].as_u64().unwrap_or(0);
                        let visible_to = (flags & EPHEMERAL != 0).then_some(user);
                        self.create(channel, body, visible_to, Some(token))?
                    }
                };
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            ("GET", Some(id)) => {
                let id = self.webhook_message(id, token)?;
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            ("PATCH", Some(id)) => {
                let id = self.webhook_message(id, token)?;
                let edited = self.edit(id, body)?;
                if matches!(stage, Stage::Deferred { original, .. } if id == original) {
                    self.fill_deferred(token);
                }
                Ok((200, Some(edited)))
            }
            ("DELETE", Some(id)) => {
                let id = self.webhook_message(id, token)?;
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
            global_commands: Vec::new(),
            guild_commands: BTreeMap::new(),
            activity: 0,
            interactions: HashMap::new(),
            next_id: 800_000_000_000_000_000,
            gateway: None,
            ws_url: format!("ws://{}", gateway.local_addr().unwrap()),
            rest_url: rest_url.clone(),
            gone: Vec::new(),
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

    /// Every rule the bot broke so far, including interactions it has left unanswered or deferred
    /// without an answer. Call it once the bot has settled.
    pub fn violations(&self) -> Vec<String> {
        let state = self.state();
        let unanswered = state
            .unanswered()
            .into_iter()
            .map(|id| format!("interaction {id} was never acknowledged"));
        let unfilled = state
            .unfilled()
            .into_iter()
            .map(|id| format!("interaction {id} was deferred but never answered"));
        let violations = state.violations.iter().cloned();
        violations.chain(unanswered).chain(unfilled).collect()
    }

    fn dispatch(
        &self,
        kind: Kind,
        user: u64,
        channel: u64,
        data: Value,
        message: Option<u64>,
    ) -> String {
        self.dispatch_in(true, kind, user, channel, data, message)
    }

    /// Like `dispatch`; `in_guild` false sends a DM interaction, with no guild, member or guild
    /// channel.
    fn dispatch_in(
        &self,
        in_guild: bool,
        kind: Kind,
        user: u64,
        channel: u64,
        mut data: Value,
        message: Option<u64>,
    ) -> String {
        let mut state = self.state();
        let id = state.id();
        let token = format!("token-{id}");
        let guild = state.guild.id;
        let mut event = if in_guild {
            let mut member = state.member(user);
            let user_permissions = state.member_permissions(user).to_string();
            member["permissions"] = json!(user_permissions);
            if matches!(kind, Kind::Command | Kind::Autocomplete) {
                data["guild_id"] = json!(guild.to_string());
            }
            let mut partial_channel = state.channel(channel);
            partial_channel["permissions"] = json!(user_permissions);
            json!({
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
                "channel": partial_channel,
                "guild": { "id": guild.to_string(), "locale": "en-US", "features": [] },
                "app_permissions": state.guild.bot_permissions.to_string(),
                "entitlements": [],
                "authorizing_integration_owners": { "0": guild.to_string() },
                "context": 0,
                "attachment_size_limit": state.guild.uploads.per_file,
            })
        } else {
            json!({
                "id": id.to_string(),
                "application_id": APPLICATION_ID.to_string(),
                "type": kind as u8,
                "token": token,
                "version": 1,
                "channel_id": channel.to_string(),
                "user": state.user(user),
                "data": data,
                "locale": "en-US",
                "channel": { "id": channel.to_string(), "type": 1 },
                "entitlements": [],
                "authorizing_integration_owners": { "1": user.to_string() },
                "context": 1,
                "attachment_size_limit": state.guild.uploads.per_file,
            })
        };
        if let Some(message) = message.and_then(|id| state.message(id)) {
            event["message"] = state.message_json(message);
        }
        state.interactions.insert(
            token.clone(),
            Interaction {
                id,
                user,
                channel,
                kind,
                created: Instant::now(),
                spent: Duration::ZERO,
                stage: Stage::Pending,
                message,
            },
        );
        state.emit("INTERACTION_CREATE", event);
        token
    }

    /// `user` runs `/gym …` in the bot's channel; `options` are the `gym` command's options.
    /// Returns its token.
    pub fn gym(&self, user: u64, options: Value) -> String {
        let channel = self.state().guild.channel_id;
        self.gym_in(user, channel, options)
    }

    fn gym_data(&self, mut options: Value) -> Value {
        let mut resolved = json!({ "users": {}, "members": {}, "roles": {}, "attachments": {} });
        self.state().resolve(&mut options, &mut resolved);
        json!({
            "id": "1", "name": "gym", "type": 1, "options": options, "resolved": resolved,
        })
    }

    /// `user` runs `/gym …` in `channel`.
    pub fn gym_in(&self, user: u64, channel: u64, options: Value) -> String {
        let data = self.gym_data(options);
        self.dispatch(Kind::Command, user, channel, data, None)
    }

    /// `user` runs `/gym …` in a direct message with the bot, outside any guild.
    pub fn gym_dm(&self, user: u64, options: Value) -> String {
        let data = self.gym_data(options);
        self.dispatch_in(
            false,
            Kind::Command,
            user,
            DM_CHANNEL_BASE + user,
            data,
            None,
        )
    }

    /// `user` types into a `/gym …` option marked `"focused": true`; the bot's choices are in
    /// `State::choices`.
    pub fn autocomplete(&self, user: u64, options: Value) -> String {
        let channel = self.state().guild.channel_id;
        let data = json!({ "id": "1", "name": "gym", "type": 1, "options": options });
        self.dispatch(Kind::Autocomplete, user, channel, data, None)
    }

    /// `user` submits the modal the bot opened for `token`, with `fields` as (custom_id, value).
    pub fn submit_modal(&self, user: u64, token: &str, fields: &[(&str, &str)]) -> String {
        let (custom_id, channel) = {
            let state = self.state();
            let opened = state.modal(token).expect("a modal is open").to_string();
            (opened, state.interactions[token].channel)
        };
        let rows: Vec<_> = fields
            .iter()
            .map(|(id, value)| {
                json!({ "type": 1, "components": [{ "type": 4, "custom_id": id, "value": value }] })
            })
            .collect();
        let data = json!({ "custom_id": custom_id, "components": rows });
        self.dispatch(Kind::ModalSubmit, user, channel, data, None)
    }

    /// `user` clicks the button `custom_id` on `message`; panics if they couldn't see or click it.
    pub fn click(&self, user: u64, message: u64, custom_id: &str) -> String {
        let channel = {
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
            shown.channel_id
        };
        let data = json!({ "custom_id": custom_id, "component_type": 2 });
        self.dispatch(Kind::Component, user, channel, data, Some(message))
    }

    /// The file behind a Discord attachment `url` disappears from the CDN, as expired or deleted
    /// uploads do.
    pub fn lose_attachment(&self, url: &str) {
        let path = State::cdn_path(url).expect("a Discord CDN URL").to_string();
        self.state().gone.push(path);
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

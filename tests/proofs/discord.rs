//! An in-process fake of Discord's REST API and gateway. The real bot talks to it through serenity's
//! HTTP proxy setting and a real gateway connection. It enforces the Discord rules the proofs rely
//! on and records every rule a request breaks, including requests whose errors the bot swallows.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use poise::serenity_prelude::{ApplicationId, Http, HttpBuilder};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message as Frame;

pub const APPLICATION_ID: u64 = 900_000_000_000_000_001;
const BOT_ID: u64 = 900_000_000_000_000_002;
const EPHEMERAL: u64 = 1 << 6;
const ACK_DEADLINE: Duration = Duration::from_secs(3);
const LINK_PREFIX: &str = "https://discord.com/channels/";
const UNKNOWN_MESSAGE: (u16, &str) = (404, "Unknown Message");

#[derive(Debug, Clone)]
pub struct Message {
    pub id: u64,
    pub channel_id: u64,
    pub content: String,
    pub ephemeral: bool,
    pub components: Value,
    pub reactions: Vec<String>,
    /// The interaction token whose webhook owns this message; `None` for plain channel messages.
    pub token: Option<String>,
    pub deleted: bool,
}

/// A message link found in content the bot sent: the message it opens, or the dead URL.
#[derive(Debug, Clone, PartialEq)]
pub enum Link {
    Live(u64),
    Dead(String),
}

struct Interaction {
    id: u64,
    channel_id: u64,
    sent: Instant,
    acked: bool,
    deferred: Option<bool>,
    original: Option<u64>,
    filled: bool,
    modal: Option<String>,
}

pub struct State {
    pub guild_id: u64,
    pub channel_id: u64,
    pub messages: Vec<Message>,
    pub links: Vec<Link>,
    pub violations: Vec<String>,
    pub ready: bool,
    interactions: HashMap<String, Interaction>,
    members: HashMap<u64, String>,
    next_id: u64,
    gateway: Option<mpsc::UnboundedSender<(String, Value)>>,
    ws_url: String,
}

pub struct FakeDiscord {
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
    rest_url: String,
}

type Reply = Result<(u16, Option<Value>), (u16, &'static str)>;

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

    fn user(&self, id: u64) -> Value {
        let name = self
            .members
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "proof-bot".into());
        json!({
            "id": id.to_string(),
            "username": name,
            "discriminator": "0",
            "global_name": name,
            "avatar": null,
            "bot": id == BOT_ID,
        })
    }

    fn message_json(&self, m: &Message) -> Value {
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
            "attachments": [],
            "embeds": [],
            "pinned": false,
            "type": 0,
            "flags": if m.ephemeral { EPHEMERAL } else { 0 },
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
                [guild, channel, message] => {
                    let (channel, message) = (channel.parse().ok(), message.parse().ok());
                    let open = |m: &&Message| {
                        Some(m.id) == message
                            && Some(m.channel_id) == channel
                            && !m.ephemeral
                            && !m.deleted
                    };
                    (*guild == self.guild_id.to_string())
                        .then(|| self.messages.iter().find(open).map(|m| m.id))
                        .flatten()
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

    fn create(
        &mut self,
        channel_id: u64,
        data: &Value,
        ephemeral: bool,
        token: Option<&str>,
    ) -> u64 {
        let id = self.id();
        let content = data["content"].as_str().unwrap_or_default().to_string();
        self.check_links(&content);
        self.messages.push(Message {
            id,
            channel_id,
            content,
            ephemeral,
            components: data.get("components").cloned().unwrap_or(json!([])),
            reactions: Vec::new(),
            token: token.map(str::to_string),
            deleted: false,
        });
        id
    }

    fn edit(&mut self, id: u64, data: &Value) -> Value {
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
        self.message_json(&message)
    }

    fn live(&self, id: u64, token: Option<&str>) -> Result<u64, (u16, &'static str)> {
        self.messages
            .iter()
            .find(|m| m.id == id && !m.deleted && (token.is_some() || !m.ephemeral))
            .filter(|m| token.is_none_or(|t| m.token.as_deref() == Some(t)))
            .map(|m| m.id)
            .ok_or(UNKNOWN_MESSAGE)
    }

    fn handle(&mut self, method: &str, path: &str, body: &Value) -> Reply {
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
            ("GET", ["guilds", guild, "members", user]) => {
                let user: u64 = user.parse().map_err(|_| (404, "Unknown Member"))?;
                if *guild != self.guild_id.to_string() || !self.members.contains_key(&user) {
                    return Err((404, "Unknown Member"));
                }
                Ok((
                    200,
                    Some(json!({
                        "user": self.user(user),
                        "roles": [],
                        "joined_at": "2026-01-01T00:00:00.000000+00:00",
                        "deaf": false,
                        "mute": false,
                        "flags": 0,
                    })),
                ))
            }
            ("POST", ["interactions", id, token, "callback"]) => self.callback(id, token, body),
            (_, ["webhooks", app, token, rest @ ..]) => {
                if *app != APPLICATION_ID.to_string() {
                    return Err((404, "Unknown Webhook"));
                }
                self.webhook(method, token, rest, body)
            }
            ("POST", ["channels", channel, "messages"]) => {
                if *channel != self.channel_id.to_string() {
                    return Err((404, "Unknown Channel"));
                }
                let id = self.create(self.channel_id, body, false, None);
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            (method, ["channels", _, "messages", message]) => {
                let id = self.live(message.parse().unwrap_or(0), None)?;
                match method {
                    "GET" => {
                        let message = self.message(id).unwrap().clone();
                        Ok((200, Some(self.message_json(&message))))
                    }
                    "PATCH" => Ok((200, Some(self.edit(id, body)))),
                    _ => Err((405, "Method Not Allowed")),
                }
            }
            (
                "PUT",
                [
                    "channels",
                    _,
                    "messages",
                    message,
                    "reactions",
                    emoji,
                    "@me",
                ],
            ) => {
                let id = self.live(message.parse().unwrap_or(0), None)?;
                let emoji = percent_decode(emoji);
                let message = self.messages.iter_mut().find(|m| m.id == id).unwrap();
                message.reactions.push(emoji);
                Ok((204, None))
            }
            _ => Err((404, "Unhandled route")),
        }
    }

    fn callback(&mut self, id: &str, token: &str, body: &Value) -> Reply {
        let mut interaction = self
            .interactions
            .remove(token)
            .ok_or((404, "Unknown interaction"))?;
        if interaction.id.to_string() != id {
            self.interactions.insert(token.to_string(), interaction);
            return Err((404, "Unknown interaction"));
        }
        if interaction.acked {
            self.interactions.insert(token.to_string(), interaction);
            return Err((400, "Interaction has already been acknowledged"));
        }
        let waited = interaction.sent.elapsed();
        if waited > ACK_DEADLINE {
            self.violations
                .push(format!("interaction {id} acknowledged after {waited:?}"));
        }
        interaction.acked = true;
        let data = &body["data"];
        let ephemeral = data["flags"].as_u64().unwrap_or(0) & EPHEMERAL != 0;
        match body["type"].as_u64() {
            Some(4) => {
                let original = self.create(interaction.channel_id, data, ephemeral, Some(token));
                interaction.original = Some(original);
                interaction.filled = true;
            }
            Some(5) => {
                let placeholder = json!({ "content": "" });
                let original =
                    self.create(interaction.channel_id, &placeholder, ephemeral, Some(token));
                interaction.original = Some(original);
                interaction.deferred = Some(ephemeral);
            }
            Some(6) => {}
            Some(9) => interaction.modal = data["custom_id"].as_str().map(str::to_string),
            _ => {
                self.interactions.insert(token.to_string(), interaction);
                return Err((400, "Unsupported interaction response type"));
            }
        }
        self.interactions.insert(token.to_string(), interaction);
        Ok((204, None))
    }

    fn webhook(&mut self, method: &str, token: &str, rest: &[&str], body: &Value) -> Reply {
        let interaction = self
            .interactions
            .get(token)
            .ok_or((404, "Unknown Webhook"))?;
        if !interaction.acked {
            return Err((404, "Unknown Webhook"));
        }
        let (original, deferred, filled, channel) = (
            interaction.original,
            interaction.deferred,
            interaction.filled,
            interaction.channel_id,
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
                        self.edit(original, body);
                        self.interactions.get_mut(token).unwrap().filled = true;
                        original
                    }
                    _ => {
                        let ephemeral = body["flags"].as_u64().unwrap_or(0) & EPHEMERAL != 0;
                        self.create(channel, body, ephemeral, Some(token))
                    }
                };
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            ("GET", Some(id)) => {
                let id = self.live(id, Some(token))?;
                let message = self.message(id).unwrap().clone();
                Ok((200, Some(self.message_json(&message))))
            }
            ("PATCH", Some(id)) => {
                let id = self.live(id, Some(token))?;
                Ok((200, Some(self.edit(id, body))))
            }
            ("DELETE", Some(id)) => {
                let id = self.live(id, Some(token))?;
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

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = text
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl FakeDiscord {
    pub fn start(guild_id: u64, channel_id: u64, members: HashMap<u64, String>) -> Self {
        let rest = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let gateway = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        for listener in [&rest, &gateway] {
            listener.set_nonblocking(true).unwrap();
        }
        let rest_url = format!("http://{}", rest.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State {
            guild_id,
            channel_id,
            messages: Vec::new(),
            links: Vec::new(),
            violations: Vec::new(),
            ready: false,
            interactions: HashMap::new(),
            members,
            next_id: 800_000_000_000_000_000,
            gateway: None,
            ws_url: format!("ws://{}", gateway.local_addr().unwrap()),
        }));
        let changed = Arc::new(Notify::new());
        let (s, c) = (state.clone(), changed.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let rest = TcpListener::from_std(rest).unwrap();
                let gateway = TcpListener::from_std(gateway).unwrap();
                tokio::spawn(serve_rest(rest, s.clone(), c.clone()));
                serve_gateway(gateway, s, c).await;
            });
        });
        Self {
            state,
            changed,
            rest_url,
        }
    }

    /// The bot's real HTTP client, sent to this fake instead of discord.com.
    pub fn http(&self) -> Http {
        HttpBuilder::new("proof-token")
            .proxy(&self.rest_url)
            .ratelimiter_disabled(true)
            .application_id(ApplicationId::new(APPLICATION_ID))
            .build()
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Waits until `done` holds, failing the proof with `what` after 10 seconds.
    pub async fn wait_for(&self, what: &str, done: impl Fn(&State) -> bool) {
        if !self.wait(Duration::from_secs(10), done).await {
            let violations = self.state().violations.clone();
            panic!("timed out waiting for {what}; violations: {violations:?}");
        }
    }

    /// Waits up to `within` of real time for `done` to hold.
    pub async fn wait(&self, within: Duration, done: impl Fn(&State) -> bool) -> bool {
        let deadline = Instant::now() + within;
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if done(&self.state()) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            let _ = tokio::time::timeout(Duration::from_millis(50), notified).await;
        }
    }

    fn dispatch(&self, kind: u64, user: u64, data: Value) -> String {
        let mut state = self.state();
        let id = state.id();
        let token = format!("token-{id}");
        let (guild, channel) = (state.guild_id, state.channel_id);
        let event = json!({
            "id": id.to_string(),
            "application_id": APPLICATION_ID.to_string(),
            "type": kind,
            "token": token,
            "version": 1,
            "guild_id": guild.to_string(),
            "channel_id": channel.to_string(),
            "member": {
                "user": state.user(user),
                "roles": [],
                "joined_at": "2026-01-01T00:00:00.000000+00:00",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "0",
            },
            "data": data,
            "locale": "en-US",
            "guild_locale": "en-US",
            "app_permissions": "0",
            "entitlements": [],
            "authorizing_integration_owners": {},
            "context": 0,
            "attachment_size_limit": 10_485_760,
        });
        state.interactions.insert(
            token.clone(),
            Interaction {
                id,
                channel_id: channel,
                sent: Instant::now(),
                acked: false,
                deferred: None,
                original: None,
                filled: false,
                modal: None,
            },
        );
        let gateway = state.gateway.as_ref().expect("the bot is connected");
        gateway
            .send(("INTERACTION_CREATE".into(), event))
            .expect("gateway is open");
        token
    }

    /// Sends `/gym …` as `user`; `options` are the `gym` command's options. Returns its token.
    pub fn gym(&self, user: u64, options: Value) -> String {
        let data = json!({ "id": "1", "name": "gym", "type": 1, "options": options });
        self.dispatch(2, user, data)
    }

    /// Submits the modal the bot opened for `token`, with `fields` as (custom_id, value).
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
        self.dispatch(
            5,
            user,
            json!({ "custom_id": custom_id, "components": rows }),
        )
    }
}

async fn serve_rest(listener: TcpListener, state: Arc<Mutex<State>>, changed: Arc<Notify>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(rest_connection(stream, state.clone(), changed.clone()));
    }
}

async fn rest_connection(
    stream: TcpStream,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let mut words = line.split_whitespace();
        let (method, target) = (
            words.next().unwrap_or("").to_string(),
            words.next().unwrap_or(""),
        );
        let path = target.split('?').next().unwrap_or("");
        let path = path.strip_prefix("/api/v10").unwrap_or(path).to_string();
        let mut length = 0;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).await?;
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await?;
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let (status, json) = {
            let mut state = state.lock().unwrap();
            match state.handle(&method, &path, &body) {
                Ok(reply) => reply,
                Err((status, reason)) => {
                    state
                        .violations
                        .push(format!("{method} {path} rejected: {status} {reason}"));
                    (status, Some(json!({ "message": reason, "code": 0 })))
                }
            }
        };
        changed.notify_waiters();
        let text = json.map(|v| v.to_string()).unwrap_or_default();
        let head = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n",
            text.len()
        );
        write.write_all(head.as_bytes()).await?;
        write.write_all(text.as_bytes()).await?;
    }
}

async fn serve_gateway(listener: TcpListener, state: Arc<Mutex<State>>, changed: Arc<Notify>) {
    while let Ok((stream, _)) = listener.accept().await {
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            continue;
        };
        let hello =
            json!({ "op": 10, "d": { "heartbeat_interval": 86_400_000 }, "s": null, "t": null });
        if ws.send(Frame::Text(hello.to_string())).await.is_err() {
            continue;
        }
        let identified = loop {
            match ws.next().await {
                Some(Ok(Frame::Text(text))) => {
                    let frame: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if frame["op"] == 2 {
                        break true;
                    }
                }
                Some(Ok(_)) => {}
                _ => break false,
            }
        };
        if !identified {
            continue;
        }
        let (events, mut queue) = mpsc::unbounded_channel();
        let ready = {
            let mut state = state.lock().unwrap();
            state.gateway = Some(events);
            json!({
                "v": 10,
                "user": state.user(BOT_ID),
                "guilds": [],
                "session_id": "proof-session",
                "resume_gateway_url": state.ws_url,
                "shard": [0, 1],
                "application": { "id": APPLICATION_ID.to_string(), "flags": 0 },
            })
        };
        let mut seq = 1;
        let frame = json!({ "op": 0, "s": seq, "t": "READY", "d": ready });
        if ws.send(Frame::Text(frame.to_string())).await.is_err() {
            continue;
        }
        state.lock().unwrap().ready = true;
        changed.notify_waiters();
        loop {
            tokio::select! {
                incoming = ws.next() => match incoming {
                    Some(Ok(Frame::Text(text))) => {
                        let frame: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        if frame["op"] == 1 {
                            let ack = json!({ "op": 11, "d": null, "s": null, "t": null });
                            let _ = ws.send(Frame::Text(ack.to_string())).await;
                        }
                    }
                    Some(Ok(_)) => {}
                    _ => break,
                },
                Some((kind, data)) = queue.recv() => {
                    seq += 1;
                    let frame = json!({ "op": 0, "s": seq, "t": kind, "d": data });
                    if ws.send(Frame::Text(frame.to_string())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let mut state = state.lock().unwrap();
        state.gateway = None;
        state.ready = false;
    }
}

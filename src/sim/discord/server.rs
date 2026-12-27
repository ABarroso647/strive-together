use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message as Frame;

use super::{APPLICATION_ID, Attachment, BOT_ID, Body, Rejection, Request, State, Uploads};

const HEARTBEAT_MS: u64 = 41_250;
const TOO_LARGE: Rejection = (413, "Request entity too large");

pub(crate) fn percent_decode(text: &str) -> String {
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

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let mut from = 0;
    while let Some(at) = haystack[from..].iter().position(|&b| b == first) {
        let start = from + at;
        if haystack[start + 1..].starts_with(rest) {
            return Some(start);
        }
        from = start + 1;
    }
    None
}

/// Splits a multipart/form-data body into `payload_json` and the uploaded files, within the
/// upload limits.
fn multipart(body: &[u8], boundary: &str, uploads: Uploads) -> Result<Body, Rejection> {
    if body.len() > uploads.per_request {
        return Err(TOO_LARGE);
    }
    let delimiter = format!("--{boundary}");
    let mut json = Value::Null;
    let mut files = Vec::new();
    let mut rest = body;
    while let Some(start) = find(rest, delimiter.as_bytes()) {
        rest = &rest[start + delimiter.len()..];
        if rest.starts_with(b"--") {
            break;
        }
        let Some(head_end) = find(rest, b"\r\n\r\n") else {
            break;
        };
        let head = String::from_utf8_lossy(&rest[..head_end]).to_string();
        let content = &rest[head_end + 4..];
        let end = find(content, delimiter.as_bytes()).unwrap_or(content.len());
        let part = content[..end]
            .strip_suffix(b"\r\n")
            .unwrap_or(&content[..end]);
        let field = |name: &str| {
            let key = format!("{name}=\"");
            head.split(&key)
                .nth(1)?
                .split('"')
                .next()
                .map(str::to_string)
        };
        match field("filename") {
            Some(filename) => {
                if part.len() > uploads.per_file {
                    return Err(TOO_LARGE);
                }
                files.push(Attachment {
                    filename,
                    bytes: part.to_vec(),
                });
            }
            None if field("name").as_deref() == Some("payload_json") => {
                json = serde_json::from_slice(part).unwrap_or(Value::Null);
            }
            None => {}
        }
        rest = &content[end..];
    }
    Ok(Body { json, files })
}

pub(crate) async fn serve_rest(listener: TcpListener, state: Arc<Mutex<State>>) {
    while let Ok((stream, _)) = listener.accept().await {
        state.lock().unwrap().activity += 1;
        let _ = stream.set_nodelay(true);
        tokio::spawn(rest_connection(stream, state.clone()));
    }
}

async fn read_chunked(
    reader: &mut BufReader<impl AsyncReadExt + Unpin>,
) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        reader.read_line(&mut size).await?;
        let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        let mut chunk = vec![0; size + 2];
        reader.read_exact(&mut chunk).await?;
        if size == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&chunk[..size]);
    }
}

async fn rest_connection(stream: TcpStream, state: Arc<Mutex<State>>) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        state.lock().unwrap().activity += 1;
        let mut words = line.split_whitespace();
        let method = words.next().unwrap_or("").to_string();
        let target = words.next().unwrap_or("");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let path = path.strip_prefix("/api/v10").unwrap_or(path).to_string();
        let query = query.to_string();
        let (mut length, mut chunked, mut boundary) = (0, false, None);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).await?;
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            let Some((name, value)) = header.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap_or(0),
                "transfer-encoding" => chunked = value.eq_ignore_ascii_case("chunked"),
                "content-type" => {
                    boundary = value
                        .split("boundary=")
                        .nth(1)
                        .map(|b| b.trim_matches('"').to_string())
                }
                _ => {}
            }
        }
        let raw = if chunked {
            read_chunked(&mut reader).await?
        } else {
            let mut raw = vec![0; length];
            reader.read_exact(&mut raw).await?;
            raw
        };
        if method == "GET" && path.starts_with("/cdn/") {
            let (status, bytes) = {
                let mut state = state.lock().unwrap();
                let served = state.cdn(&path);
                state.requests.push(Request {
                    method: method.clone(),
                    path: path.clone(),
                    status: served.0,
                });
                state.charge(served.1.len());
                served
            };
            write
                .write_all(&response(status, "image/png", &bytes))
                .await?;
            continue;
        }
        let body = match &boundary {
            Some(boundary) => multipart(&raw, boundary, state.lock().unwrap().guild.uploads),
            None => Ok(Body {
                json: serde_json::from_slice(&raw).unwrap_or(Value::Null),
                files: Vec::new(),
            }),
        };
        let (status, text) = {
            let mut state = state.lock().unwrap();
            let reply = body.and_then(|body| state.handle(&method, &path, &query, body));
            let (status, json) = match reply {
                Ok(reply) => reply,
                Err(rejection) => {
                    state.reject(&method, &path, rejection);
                    let (status, reason) = rejection;
                    (status, Some(json!({ "message": reason, "code": 0 })))
                }
            };
            state.requests.push(Request {
                method: method.clone(),
                path: path.clone(),
                status,
            });
            let text = json.map(|v| v.to_string()).unwrap_or_default();
            state.charge(raw.len() + text.len());
            (status, text)
        };
        write
            .write_all(&response(status, "application/json", text.as_bytes()))
            .await?;
    }
}

/// A whole HTTP response in one buffer: written in two parts, Nagle's algorithm holds the second
/// part back until the client's delayed ACK, a 40 ms stall in real time.
fn response(status: u16, content_type: &str, body: &[u8]) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    [head.as_bytes(), body].concat()
}

fn frame(op: u8, seq: Option<u64>, kind: Option<&str>, data: Value) -> Frame {
    Frame::Text(json!({ "op": op, "s": seq, "t": kind, "d": data }).to_string())
}

pub(crate) async fn serve_gateway(listener: TcpListener, state: Arc<Mutex<State>>) {
    while let Ok((stream, _)) = listener.accept().await {
        state.lock().unwrap().activity += 1;
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            continue;
        };
        let hello = json!({ "heartbeat_interval": HEARTBEAT_MS });
        if ws.send(frame(10, None, None, hello)).await.is_err() {
            continue;
        }
        let identified = loop {
            match ws.next().await {
                Some(Ok(Frame::Text(text))) => {
                    let sent: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    if sent["op"] == 2 {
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
        let (ready, guild) = {
            let mut state = state.lock().unwrap();
            state.gateway = Some(events);
            let ready = json!({
                "v": 10,
                "user": state.user(BOT_ID),
                "guilds": [{ "id": state.guild.id.to_string(), "unavailable": true }],
                "session_id": "proof-session",
                "resume_gateway_url": state.ws_url,
                "shard": [0, 1],
                "application": { "id": APPLICATION_ID.to_string(), "flags": 0 },
            });
            (ready, state.guild_create())
        };
        let mut seq = 0;
        let mut opened = true;
        for (kind, data) in [("READY", ready), ("GUILD_CREATE", guild)] {
            seq += 1;
            opened &= ws.send(frame(0, Some(seq), Some(kind), data)).await.is_ok();
        }
        if !opened {
            continue;
        }
        state.lock().unwrap().ready = true;
        loop {
            tokio::select! {
                incoming = ws.next() => match incoming {
                    Some(Ok(Frame::Text(text))) => {
                        state.lock().unwrap().activity += 1;
                        let sent: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                        if sent["op"] == 1 && ws.send(frame(11, None, None, Value::Null)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                    _ => break,
                },
                Some((kind, data)) = queue.recv() => {
                    seq += 1;
                    state.lock().unwrap().activity += 1;
                    if ws.send(frame(0, Some(seq), Some(&kind), data)).await.is_err() {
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

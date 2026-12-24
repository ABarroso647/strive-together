use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui_image::picker::Picker;
use ratatui_image::picker::cap_parser::{Parser, QueryStdioOptions};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::pty::{OpenptFlags, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, OptionalActions, Termios};

const REPLY_TIMEOUT: Duration = Duration::from_millis(2500);
const QUIET_AFTER_STATUS: Duration = Duration::from_millis(400);
const STATUS_BYTES: &[u8] = b"\x1b[0n";

pub enum Detection {
    Picker(Picker),
    Cancelled,
}

/// Asks the terminal what it can draw, reading the reply straight from the tty so late replies
/// are consumed here instead of being typed into the channel.
pub fn detect() -> Detection {
    let Ok(tty) = OpenOptions::new().read(true).write(true).open("/dev/tty") else {
        return Detection::Picker(Picker::halfblocks());
    };
    match query(&tty, REPLY_TIMEOUT, QUIET_AFTER_STATUS) {
        Outcome::Cancelled => Detection::Cancelled,
        Outcome::Replies(bytes) => {
            Detection::Picker(from_replies(&bytes).unwrap_or_else(Picker::halfblocks))
        }
    }
}

pub enum Outcome {
    Cancelled,
    Replies(Vec<u8>),
}

fn raw(termios: Termios) -> Termios {
    let mut raw = termios;
    raw.local_modes &= !(LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG);
    raw
}

fn query(tty: &File, total: Duration, grace: Duration) -> Outcome {
    let Ok(original) = rustix::termios::tcgetattr(tty) else {
        return Outcome::Replies(Vec::new());
    };
    if rustix::termios::tcsetattr(tty, OptionalActions::Drain, &raw(original.clone())).is_err() {
        return Outcome::Replies(Vec::new());
    }
    let outcome = read_replies(tty, total, grace);
    let _ = rustix::termios::tcsetattr(tty, OptionalActions::Now, &original);
    outcome
}

fn read_replies(tty: &File, total: Duration, grace: Duration) -> Outcome {
    let query = Parser::query(
        false,
        QueryStdioOptions {
            kitty_compression: true,
            ..QueryStdioOptions::default()
        },
    );
    if (&*tty).write_all(query.as_bytes()).is_err() {
        return Outcome::Replies(Vec::new());
    }
    let mut bytes = Vec::new();
    let mut status = false;
    let mut deadline = Instant::now() + total;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let wait = Timespec::try_from(deadline - now).unwrap_or_default();
        let mut fds = [PollFd::new(&tty, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Ok(0) => continue,
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => break,
        }
        let mut buf = [0u8; 256];
        let n = match (&*tty).read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        if buf[..n].contains(&0x03) {
            return Outcome::Cancelled;
        }
        bytes.extend_from_slice(&buf[..n]);
        while let Some(at) = bytes
            .windows(STATUS_BYTES.len())
            .position(|w| w == STATUS_BYTES)
        {
            bytes.drain(at..at + STATUS_BYTES.len());
            status = true;
        }
        if status {
            deadline = Instant::now() + grace;
        }
    }
    Outcome::Replies(bytes)
}

fn from_replies(bytes: &[u8]) -> Option<Picker> {
    if bytes.is_empty() {
        return None;
    }
    let (master, slave) = open_pty()?;
    let _ = rustix::termios::tcsetattr(
        &slave,
        OptionalActions::Drain,
        &raw(rustix::termios::tcgetattr(&slave).ok()?),
    );
    let reply = [bytes, STATUS_BYTES].concat();
    write_all(&master, &reply)?;
    let stdin = slave.try_clone().ok()?;
    let picker = Picker::from_query_stdio_with_options(QueryStdioOptions {
        stdio: Some((stdin, slave)),
        ..QueryStdioOptions::default()
    })
    .ok();
    drop(master);
    picker
}

fn open_pty() -> Option<(OwnedFd, OwnedFd)> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).ok()?;
    unlockpt(&master).ok()?;
    let name = ptsname(&master, Vec::new()).ok()?;
    let slave = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    Some((master, slave))
}

fn write_all(fd: &OwnedFd, mut data: &[u8]) -> Option<()> {
    while !data.is_empty() {
        match rustix::io::write(fd, data) {
            Ok(0) => return None,
            Ok(n) => data = &data[n..],
            Err(Errno::INTR) => continue,
            Err(_) => return None,
        }
    }
    Some(())
}

/// Turns raw tty bytes into key and mouse events, dropping terminal replies (`ESC _G…ESC \`,
/// CSI/OSC answers) so they never reach the input box.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut used = 0;
        while used < self.buf.len() {
            let rest = &self.buf[used..];
            match rest[0] {
                0x1b => match escape(rest, &mut out) {
                    Some(len) => used += len,
                    None => break,
                },
                byte => {
                    let len = ground(byte, rest, &mut out);
                    if len == 0 {
                        break;
                    }
                    used += len;
                }
            }
        }
        self.buf.drain(..used);
        out
    }

    pub fn pending_esc(&self) -> bool {
        self.buf == [0x1b]
    }

    pub fn flush(&mut self) -> Option<Event> {
        self.pending_esc().then(|| {
            self.buf.clear();
            key(KeyCode::Esc)
        })
    }
}

fn escape(bytes: &[u8], out: &mut Vec<Event>) -> Option<usize> {
    let next = *bytes.get(1)?;
    match next {
        b'[' => {
            for (offset, &byte) in bytes[2..].iter().enumerate() {
                if byte == 0x1b {
                    return Some(offset + 2);
                }
                if !(0x20..=0x7e).contains(&byte) {
                    return Some(offset + 3);
                }
                if (0x40..=0x7e).contains(&byte) {
                    csi(&bytes[2..offset + 2], byte, out);
                    return Some(offset + 3);
                }
            }
            None
        }
        b'O' => {
            let b = *bytes.get(2)?;
            out.extend(cursor_key(b).map(key));
            Some(3)
        }
        b']' | b'_' | b'P' | b'^' | b'X' => {
            let len = string_end(bytes, next == b']')?;
            Some(len)
        }
        b'\x1b' => {
            out.push(key(KeyCode::Esc));
            Some(1)
        }
        _ => {
            out.push(key(KeyCode::Esc));
            Some(1)
        }
    }
}

fn string_end(bytes: &[u8], allow_bel: bool) -> Option<usize> {
    let mut i = 2;
    while i < bytes.len() {
        if allow_bel && bytes[i] == 0x07 {
            return Some(i + 1);
        }
        if bytes[i] == 0x1b {
            if let Some(b'\\') = bytes.get(i + 1) {
                return Some(i + 2);
            }
            if i + 1 == bytes.len() {
                return None;
            }
        }
        i += 1;
    }
    None
}

fn ground(byte: u8, rest: &[u8], out: &mut Vec<Event>) -> usize {
    match byte {
        0x03 => out.push(Event::Key(KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        ))),
        b'\r' | b'\n' => out.push(key(KeyCode::Enter)),
        b'\t' => out.push(key(KeyCode::Tab)),
        0x7f | 0x08 => out.push(key(KeyCode::Backspace)),
        0x20..=0x7e => out.push(key(KeyCode::Char(char::from(byte)))),
        0xc2..=0xf4 => {
            let len = match byte {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                _ => 4,
            };
            let Some(slice) = rest.get(..len) else {
                return 0;
            };
            return match std::str::from_utf8(slice) {
                Ok(text) => {
                    if let Some(ch) = text.chars().next() {
                        out.push(key(KeyCode::Char(ch)));
                    }
                    len
                }
                Err(_) => 1,
            };
        }
        _ => {}
    }
    1
}
fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn cursor_key(b: u8) -> Option<KeyCode> {
    Some(match b {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        _ => return None,
    })
}

fn csi(params: &[u8], last: u8, out: &mut Vec<Event>) {
    let Ok(params) = std::str::from_utf8(params) else {
        return;
    };
    if let Some(code) = cursor_key(last) {
        out.push(key(code));
        return;
    }
    match last {
        b'~' => {
            let code = match params {
                "5" => Some(KeyCode::PageUp),
                "6" => Some(KeyCode::PageDown),
                "1" | "7" => Some(KeyCode::Home),
                "4" | "8" => Some(KeyCode::End),
                _ => None,
            };
            if let Some(code) = code {
                out.push(key(code));
            }
        }
        b'M' if params.starts_with('<') => {
            let button = params[1..]
                .split(';')
                .next()
                .and_then(|b| b.parse::<u16>().ok());
            let kind = match button {
                Some(64) => MouseEventKind::ScrollUp,
                Some(65) => MouseEventKind::ScrollDown,
                _ => return,
            };
            out.push(Event::Mouse(MouseEvent {
                kind,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            }));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui_image::picker::{Capability, ProtocolType};
    use std::thread;

    fn respond(first: Vec<u8>, late: Option<Vec<u8>>) -> (Outcome, Duration) {
        let (master, slave) = open_pty().unwrap();
        let slave = File::from(slave);
        let responder = thread::spawn(move || {
            let master = File::from(master);
            let mut buf = [0u8; 512];
            let _ = (&master).read(&mut buf);
            let _ = (&master).write_all(&first);
            if let Some(late) = late {
                thread::sleep(Duration::from_millis(60));
                let _ = (&master).write_all(&late);
            }
            master
        });
        let start = Instant::now();
        let outcome = query(
            &slave,
            Duration::from_millis(4000),
            Duration::from_millis(250),
        );
        let _master = responder.join().unwrap();
        (outcome, start.elapsed())
    }

    #[test]
    fn decoder_handles_splits_replies_and_edge_bytes() {
        let mut d = Decoder::new();
        assert!(d.feed(b"\x1b").is_empty() && d.pending_esc());
        assert_eq!(d.feed(b"[A"), vec![key(KeyCode::Up)]);
        assert!(d.feed(b"\x1b").is_empty());
        assert_eq!(d.flush(), Some(key(KeyCode::Esc)));
        assert!(
            d.feed(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;4c\x1b]0;t\x07")
                .is_empty()
        );
        assert_eq!(d.feed(b"\x1b[\x1b[A"), vec![key(KeyCode::Up)]);
        assert_eq!(d.feed(&[0xc3, 0x1b, b'[', b'A']), vec![key(KeyCode::Up)]);
        assert!(d.feed(b"\x1b[").is_empty());
        assert_eq!(d.feed(b"A"), vec![key(KeyCode::Up)]);
        let euro = "é".as_bytes();
        assert!(d.feed(&euro[..1]).is_empty());
        assert_eq!(d.feed(&euro[1..]), vec![key(KeyCode::Char('é'))]);
        assert_eq!(
            d.feed(b"\x1b[6~\x1bOB"),
            vec![key(KeyCode::PageDown), key(KeyCode::Down)]
        );
        let up = d.feed(b"\x1b[<64;1;1M");
        assert!(matches!(
            up.as_slice(),
            [Event::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                ..
            })]
        ));
        let down = d.feed(b"\x1b[<65;1;1M");
        assert!(matches!(
            down.as_slice(),
            [Event::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollDown,
                ..
            })]
        ));
    }

    #[test]
    fn query_keeps_late_kitty_replies_and_cancels() {
        let late = b"\x1b_Gi=31;OK\x1b\\\x1b_Gi=32;OK\x1b\\\x1b[?62;4c\x1b[6;20;10t".to_vec();
        let (outcome, elapsed) = respond(b"\x1b[0n".to_vec(), Some(late));
        assert!(elapsed < Duration::from_millis(2000));
        let Outcome::Replies(bytes) = outcome else {
            panic!("cancelled")
        };
        assert!(!bytes.windows(4).any(|w| w == STATUS_BYTES));
        let picker = from_replies(&bytes).unwrap();
        assert_eq!(
            (
                picker.protocol_type(),
                picker.font_size().width,
                picker.font_size().height
            ),
            (ProtocolType::Kitty, 10, 20)
        );
        assert!(
            picker
                .capabilities()
                .contains(&Capability::KittyCompression)
        );
        assert!(from_replies(b"").is_none());
        assert!(matches!(
            respond(b"\x03".to_vec(), None).0,
            Outcome::Cancelled
        ));
    }
}

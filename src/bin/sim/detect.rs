use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind,
};
use ratatui_image::picker::Picker;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::pty::{OpenptFlags, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, OptionalActions};

const REPLY_TIMEOUT: Duration = Duration::from_millis(2500);
const QUIET_AFTER_STATUS: Duration = Duration::from_millis(400);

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

fn query(tty: &File, total: Duration, grace: Duration) -> Outcome {
    let Ok(original) = rustix::termios::tcgetattr(tty) else {
        return Outcome::Replies(Vec::new());
    };
    let mut raw = original.clone();
    raw.local_modes &= !(LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG);
    if rustix::termios::tcsetattr(tty, OptionalActions::Drain, &raw).is_err() {
        return Outcome::Replies(Vec::new());
    }
    let outcome = read_replies(tty, total, grace);
    let _ = rustix::termios::tcsetattr(tty, OptionalActions::Now, &original);
    outcome
}

fn read_replies(tty: &File, total: Duration, grace: Duration) -> Outcome {
    let query = ratatui_image::picker::cap_parser::Parser::query(
        false,
        QueryStdioOptions {
            kitty_compression: true,
            ..QueryStdioOptions::default()
        },
    );
    if (&*tty).write_all(query.as_bytes()).is_err() {
        return Outcome::Replies(Vec::new());
    }
    let mut parser = ratatui_image::picker::cap_parser::Parser::new();
    let mut bytes = Vec::new();
    let mut status = false;
    let start = Instant::now();
    let mut last = start;
    loop {
        let now = Instant::now();
        if now.saturating_duration_since(start) >= total {
            break;
        }
        let wait = if status {
            let quiet = now.saturating_duration_since(last);
            if quiet >= grace {
                break;
            }
            grace - quiet
        } else {
            total - now.saturating_duration_since(start)
        };
        let timeout = wait.as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut fds = [PollFd::new(&tty, PollFlags::IN)];
        let ready = match poll(&mut fds, timeout) {
            Ok(ready) => ready,
            Err(Errno::INTR) => continue,
            Err(_) => break,
        };
        if ready == 0 {
            continue;
        }
        let mut buf = [0u8; 256];
        let n = match (&*tty).read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        last = Instant::now();
        for &byte in &buf[..n] {
            if byte == 0x03 {
                return Outcome::Cancelled;
            }
            bytes.push(byte);
            for response in parser.push(char::from(byte)) {
                if matches!(
                    response,
                    ratatui_image::picker::cap_parser::Response::Status
                ) {
                    status = true;
                }
            }
        }
    }
    Outcome::Replies(bytes)
}

fn from_replies(bytes: &[u8]) -> Option<Picker> {
    if bytes.is_empty() {
        return None;
    }
    let (master, slave) = open_pty()?;
    let mut raw = rustix::termios::tcgetattr(&slave).ok()?;
    raw.local_modes &= !(LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG);
    let _ = rustix::termios::tcsetattr(&slave, OptionalActions::Drain, &raw);
    let mut reply = without_status(bytes);
    reply.extend_from_slice(b"\x1b[0n");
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

fn without_status(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some(pos) = rest.windows(4).position(|w| w == b"\x1b[0n") {
        out.extend_from_slice(&rest[..pos]);
        rest = &rest[pos + 4..];
    }
    out.extend_from_slice(rest);
    out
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

#[derive(Default)]
enum State {
    #[default]
    Ground,
    Esc,
    Csi,
    Ss3,
    Text {
        esc: bool,
        bell: bool,
    },
    Utf8(u8),
}

/// Turns raw tty bytes into key and mouse events, dropping terminal replies (`ESC _G…ESC \`,
/// CSI/OSC answers) so they never reach the input box.
#[derive(Default)]
pub struct Decoder {
    state: State,
    seq: Vec<u8>,
    utf8: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        let mut out = Vec::new();
        for &b in bytes {
            self.byte(b, &mut out);
        }
        out
    }

    pub fn pending_esc(&self) -> bool {
        matches!(self.state, State::Esc)
    }

    pub fn flush(&mut self) -> Option<Event> {
        self.pending_esc().then(|| {
            self.state = State::Ground;
            key(KeyCode::Esc)
        })
    }

    fn byte(&mut self, b: u8, out: &mut Vec<Event>) {
        match std::mem::take(&mut self.state) {
            State::Ground => self.ground(b, out),
            State::Esc => match b {
                b'[' => {
                    self.seq.clear();
                    self.state = State::Csi;
                }
                b']' => {
                    self.state = State::Text {
                        esc: false,
                        bell: true,
                    }
                }
                b'_' | b'P' | b'^' | b'X' => {
                    self.state = State::Text {
                        esc: false,
                        bell: false,
                    }
                }
                b'O' => self.state = State::Ss3,
                b'\x1b' => {
                    out.push(key(KeyCode::Esc));
                    self.state = State::Esc;
                }
                _ => {
                    out.push(key(KeyCode::Esc));
                    self.ground(b, out);
                }
            },
            State::Csi => {
                if b == 0x1b {
                    self.seq.clear();
                    self.state = State::Esc;
                    return;
                }
                if !(0x20..=0x7e).contains(&b) {
                    self.state = State::Ground;
                    return;
                }
                if b < 0x40 {
                    self.seq.push(b);
                    self.state = State::Csi;
                    return;
                }
                let params = std::mem::take(&mut self.seq);
                self.state = State::Ground;
                csi(&params, b, out);
            }
            State::Ss3 => {
                match b {
                    b'A' => out.push(key(KeyCode::Up)),
                    b'B' => out.push(key(KeyCode::Down)),
                    b'H' => out.push(key(KeyCode::Home)),
                    b'F' => out.push(key(KeyCode::End)),
                    _ => {}
                }
                self.state = State::Ground;
            }
            State::Text { esc, bell } => {
                if esc {
                    if b == b'\\' {
                        self.state = State::Ground;
                    } else {
                        self.state = State::Text {
                            esc: b == 0x1b,
                            bell,
                        };
                    }
                } else if b == 0x1b {
                    self.state = State::Text { esc: true, bell };
                } else if bell && b == 0x07 {
                    self.state = State::Ground;
                } else {
                    self.state = State::Text { esc: false, bell };
                }
            }
            State::Utf8(len) => {
                if b & 0xc0 != 0x80 {
                    self.utf8.clear();
                    self.state = State::Ground;
                    self.ground(b, out);
                    return;
                }
                self.utf8.push(b);
                if self.utf8.len() == usize::from(len) {
                    if let Ok(text) = std::str::from_utf8(&self.utf8)
                        && let Some(ch) = text.chars().next()
                    {
                        out.push(key(KeyCode::Char(ch)));
                    }
                    self.utf8.clear();
                    self.state = State::Ground;
                } else {
                    self.state = State::Utf8(len);
                }
            }
        }
    }

    fn ground(&mut self, b: u8, out: &mut Vec<Event>) {
        self.state = State::Ground;
        match b {
            0x1b => self.state = State::Esc,
            0x03 => out.push(Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
            ))),
            b'\r' | b'\n' => out.push(key(KeyCode::Enter)),
            b'\t' => out.push(key(KeyCode::Tab)),
            0x7f | 0x08 => out.push(key(KeyCode::Backspace)),
            0x20..=0x7e => out.push(key(KeyCode::Char(char::from(b)))),
            0xc2..=0xdf => {
                self.utf8.clear();
                self.utf8.push(b);
                self.state = State::Utf8(2);
            }
            0xe0..=0xef => {
                self.utf8.clear();
                self.utf8.push(b);
                self.state = State::Utf8(3);
            }
            0xf0..=0xf4 => {
                self.utf8.clear();
                self.utf8.push(b);
                self.state = State::Utf8(4);
            }
            _ => {}
        }
    }
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn csi(params: &[u8], last: u8, out: &mut Vec<Event>) {
    let Ok(params) = std::str::from_utf8(params) else {
        return;
    };
    let code = match last {
        b'~' => match params {
            "5" => Some(KeyCode::PageUp),
            "6" => Some(KeyCode::PageDown),
            "1" | "7" => Some(KeyCode::Home),
            "4" | "8" => Some(KeyCode::End),
            _ => None,
        },
        b'A' => Some(KeyCode::Up),
        b'B' => Some(KeyCode::Down),
        b'H' => Some(KeyCode::Home),
        b'F' => Some(KeyCode::End),
        b'M' if params.starts_with('<') => {
            let button = params[1..]
                .split(';')
                .next()
                .and_then(|b| b.parse::<u16>().ok());
            let kind = match button {
                Some(64) => Some(MouseEventKind::ScrollUp),
                Some(65) => Some(MouseEventKind::ScrollDown),
                _ => None,
            };
            if let Some(kind) = kind {
                out.push(Event::Mouse(MouseEvent {
                    kind,
                    column: 0,
                    row: 0,
                    modifiers: KeyModifiers::NONE,
                }));
            }
            None
        }
        _ => None,
    };
    if let Some(code) = code {
        out.push(key(code));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui_image::picker::cap_parser::{Parser, Response};
    use ratatui_image::picker::{Capability, ProtocolType};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn parser_sees_responses_split_across_reads() {
        let all = b"\x1b_Gi=31;OK\x1b\\\x1b[?62;4c\x1b[6;20;10t\x1b[0n";
        let mut parser = Parser::new();
        let mut got = Vec::new();
        for &byte in all {
            got.extend(parser.push(char::from(byte)));
        }
        assert!(got.contains(&Response::Kitty));
        assert!(got.contains(&Response::Status));
        assert_eq!(got.len(), 4);
    }

    #[test]
    fn caught_replies_build_a_kitty_picker_with_font_and_compression() {
        let bytes = b"\x1b_Gi=31;OK\x1b\\\x1b_Gi=32;OK\x1b\\\x1b[?62;4c\x1b[6;20;10t\x1b[0n";
        let picker = from_replies(bytes).unwrap();
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        assert_eq!(
            (picker.font_size().width, picker.font_size().height),
            (10, 20)
        );
        assert!(
            picker
                .capabilities()
                .contains(&Capability::KittyCompression)
        );
    }

    #[test]
    fn no_reply_falls_back_to_halfblocks() {
        assert!(from_replies(b"").is_none());
    }

    #[test]
    fn late_kitty_reply_after_status_is_still_captured() {
        let (master, slave) = open_pty().unwrap();
        let slave = File::from(slave);
        let responder = thread::spawn(move || {
            let master = File::from(master);
            let mut buf = [0u8; 512];
            let _ = (&master).read(&mut buf);
            let _ = (&master).write_all(b"\x1b[0n");
            thread::sleep(Duration::from_millis(60));
            let _ = (&master).write_all(b"\x1b_Gi=31;OK\x1b\\\x1b[?62;4c\x1b[6;20;10t");
            master
        });
        let start = Instant::now();
        let outcome = query(
            &slave,
            Duration::from_millis(1500),
            Duration::from_millis(300),
        );
        let elapsed = start.elapsed();
        let _master = responder.join().unwrap();
        let Outcome::Replies(bytes) = outcome else {
            panic!("cancelled");
        };
        assert!(bytes.windows(4).any(|w| w == b"\x1b[0n"));
        assert!(elapsed < Duration::from_millis(1200), "{elapsed:?}");
        let picker = from_replies(&bytes).unwrap();
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        assert_eq!(
            (picker.font_size().width, picker.font_size().height),
            (10, 20)
        );
    }

    #[test]
    fn split_escape_sequence_waits_for_the_rest() {
        let mut decoder = Decoder::new();
        assert!(decoder.feed(b"\x1b").is_empty());
        assert!(decoder.pending_esc());
        assert_eq!(decoder.feed(b"[A"), vec![key(KeyCode::Up)]);
        assert!(!decoder.pending_esc());
        assert_eq!(decoder.flush(), None);
    }

    #[test]
    fn lone_escape_flushes_as_the_escape_key() {
        let mut decoder = Decoder::new();
        assert!(decoder.feed(b"\x1b").is_empty());
        assert!(decoder.pending_esc());
        assert_eq!(decoder.flush(), Some(key(KeyCode::Esc)));
        assert_eq!(decoder.flush(), None);
    }

    #[test]
    fn ctrl_c_during_query_cancels() {
        let (master, slave) = open_pty().unwrap();
        let slave = File::from(slave);
        let responder = thread::spawn(move || {
            let master = File::from(master);
            let mut buf = [0u8; 512];
            let _ = (&master).read(&mut buf);
            let _ = (&master).write_all(b"\x03");
            master
        });
        let outcome = query(
            &slave,
            Duration::from_millis(500),
            Duration::from_millis(50),
        );
        let _master = responder.join().unwrap();
        assert!(matches!(outcome, Outcome::Cancelled));
    }
}

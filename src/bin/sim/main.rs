mod app;
mod detect;
mod feed;
#[cfg(test)]
mod fixture;
mod images;
mod layout;
mod markdown;
mod media;
mod palette;
mod player;
mod wrap;

use std::io::{Read, stdout};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gym_tracker_bot::sim::scenarios;
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture, Event as TermEvent};
use ratatui::crossterm::execute;
use ratatui_image::picker::ProtocolType;

use crate::app::App;
use crate::detect::{Decoder, Detection};
use crate::images::Images;

const USAGE: &str = "usage: sim [--list] <scenario> [--speed N] [--all] [--protocol kitty|sixel|iterm2|halfblocks]\nnote: Unix-only (uses /dev/tty and rustix; does not build on Windows)";

#[derive(Debug, PartialEq)]
struct Args {
    list: bool,
    scenario: Option<String>,
    speed: f64,
    all: bool,
    protocol: Option<ProtocolType>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args {
        list: false,
        scenario: None,
        speed: 1.0,
        all: false,
        protocol: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => parsed.list = true,
            "--all" => parsed.all = true,
            "--speed" => {
                let value = args.next().ok_or("--speed needs a number")?;
                parsed.speed = value
                    .parse::<f64>()
                    .ok()
                    .filter(|s| *s > 0.0)
                    .ok_or_else(|| format!("--speed: not a positive number: {value}"))?;
            }
            "--protocol" => {
                let value = args.next().ok_or("--protocol needs a value")?;
                parsed.protocol = Some(match value.as_str() {
                    "kitty" => ProtocolType::Kitty,
                    "sixel" => ProtocolType::Sixel,
                    "iterm2" => ProtocolType::Iterm2,
                    "halfblocks" => ProtocolType::Halfblocks,
                    _ => return Err(format!("--protocol: unknown protocol {value}")),
                });
            }
            flag if flag.starts_with('-') => return Err(format!("unknown flag {flag}")),
            name if parsed.scenario.is_none() => parsed.scenario = Some(name.to_string()),
            extra => return Err(format!("unexpected argument {extra}")),
        }
    }
    Ok(parsed)
}

fn print_scenarios() {
    for scenario in scenarios() {
        println!("{:<24} {}", scenario.name, scenario.about);
    }
}

fn main() -> ExitCode {
    let args = parse_args(std::env::args().skip(1)).unwrap_or_else(|error| {
        eprintln!("{error}\n{USAGE}");
        std::process::exit(2);
    });
    if args.list {
        print_scenarios();
        return ExitCode::SUCCESS;
    }
    let Some(name) = args.scenario else {
        eprintln!("{USAGE}\n\nscenarios:");
        print_scenarios();
        return ExitCode::from(2);
    };
    let Some(scenario) = scenarios().into_iter().find(|s| s.name == name) else {
        eprintln!("unknown scenario {name}; run `sim --list`");
        return ExitCode::from(2);
    };
    let mut picker = match detect::detect() {
        Detection::Picker(picker) => picker,
        Detection::Cancelled => return ExitCode::from(130),
    };
    if let Some(protocol) = args.protocol {
        picker.set_protocol_type(protocol);
    }
    picker.set_background_color(Some(image::Rgba([0x31, 0x33, 0x38, 0xff])));
    let mut terminal = ratatui::init();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        ratatui::restore();
        previous_hook(info);
    }));
    let _ = execute!(stdout(), EnableMouseCapture);
    let mut app = App::new(
        (scenario.build)(),
        Images::new(picker),
        args.speed,
        args.all,
    );
    let result = run(&mut terminal, &mut app);
    let _ = execute!(stdout(), DisableMouseCapture);
    ratatui::restore();
    match result {
        Ok(()) => {
            println!("image protocol: {:?}", app.protocol_type());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("sim: {error}");
            ExitCode::FAILURE
        }
    }
}

fn spawn_input() -> std::io::Result<mpsc::Receiver<Vec<u8>>> {
    // The player requires a controlling terminal; no crossterm fallback.
    let tty = std::fs::File::open("/dev/tty")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut tty = &tty;
        let mut buf = [0u8; 1024];
        loop {
            match tty.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    Ok(rx)
}

fn input_wait(pending_esc: bool, next_wake: Duration) -> Duration {
    if pending_esc {
        Duration::from_millis(25)
    } else {
        next_wake
    }
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> std::io::Result<()> {
    let input = spawn_input()?;
    let mut decoder = Decoder::new();
    let mut last_size = ratatui::crossterm::terminal::size().unwrap_or((0, 0));
    while !app.quit {
        let now = Instant::now();
        app.update(now);
        if app.needs_clear() {
            terminal.clear()?;
        }
        terminal.draw(|frame| app.draw(frame, now))?;
        let timeout = app.next_wake().saturating_duration_since(Instant::now());
        let timeout = input_wait(decoder.pending_esc(), timeout);
        match input.recv_timeout(timeout) {
            Ok(bytes) => {
                for event in decoder.feed(&bytes) {
                    app.handle(event);
                }
                while let Ok(more) = input.try_recv() {
                    for event in decoder.feed(&more) {
                        app.handle(event);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(event) = decoder.flush() {
                    app.handle(event);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => app.quit = true,
        }
        let size = ratatui::crossterm::terminal::size().unwrap_or(last_size);
        if size != last_size {
            last_size = size;
            app.handle(TermEvent::Resize(size.0, size.1));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gym_tracker_bot::util::rng::Mulberry32;

    fn parse(line: &str) -> Result<Args, String> {
        parse_args(line.split_whitespace().map(String::from))
    }

    fn decode_input(bytes: &[u8]) -> Vec<TermEvent> {
        let mut decoder = Decoder::new();
        let mut out = decoder.feed(bytes);
        out.extend(decoder.flush());
        out
    }

    #[test]
    fn split_escape_waits_full_25ms() {
        assert_eq!(input_wait(true, Duration::ZERO), Duration::from_millis(25));
        assert_eq!(
            input_wait(true, Duration::from_secs(1)),
            Duration::from_millis(25)
        );
        assert_eq!(
            input_wait(false, Duration::from_millis(3)),
            Duration::from_millis(3)
        );
    }

    #[test]
    fn parses_flags_in_any_order() {
        assert_eq!(
            parse("--all season-end --speed 2 --protocol sixel"),
            Ok(Args {
                list: false,
                scenario: Some("season-end".into()),
                speed: 2.0,
                all: true,
                protocol: Some(ProtocolType::Sixel),
            })
        );
        assert!(matches!(
            parse("--protocol kitty --list"),
            Ok(Args {
                list: true,
                protocol: Some(ProtocolType::Kitty),
                ..
            })
        ));
    }

    #[test]
    fn rejects_bad_values() {
        for bad in [
            "x --speed 0",
            "x --speed -1",
            "x --protocol vt100",
            "x y",
            "x --fast",
            "--speed",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn fuzz_decoder_split_equivalence_and_real_media_mutations() {
        let mut rng = Mulberry32::new(0x1234_5678);
        let mut next = || (rng.next_f64() * 4_294_967_295.0) as u32;
        let mut cases: Vec<Vec<u8>> = vec![
            b"\x1b".to_vec(),
            b"\x1b[A".to_vec(),
            b"\x1b[".to_vec(),
            b"\x1b[6~".to_vec(),
            b"\x1b[<64;1;1M".to_vec(),
            b"\x1b_Gi=31;OK\x1b\\".to_vec(),
            b"\x1b]0;t\x07".to_vec(),
            "é🔥".as_bytes().to_vec(),
            b"\xc3\x1b[A".to_vec(),
            b"\x1b[\x1b[A".to_vec(),
        ];
        for _ in 0..12 {
            let len = (next() % 48) as usize;
            cases.push((0..len).map(|_| next() as u8).collect());
        }
        for bytes in &cases {
            let whole = decode_input(bytes);
            for split in 0..=bytes.len() {
                let mut decoder = Decoder::new();
                let mut got = decoder.feed(&bytes[..split]);
                got.extend(decoder.feed(&bytes[split..]));
                got.extend(decoder.flush());
                assert_eq!(got, whole, "split {split} of {bytes:?}");
            }
        }
        for original in [
            fixture::gif(20, 20, &[(0, 20), (120, 40)]),
            fixture::png(40, 20),
        ] {
            assert!(media::decode(&original).is_ok());
            let step = (original.len() / 64).max(1);
            for i in (0..original.len()).step_by(step) {
                let mut bad = original.clone();
                bad[i] ^= 0x5a;
                let _ = media::decode(&bad);
            }
            let _ = media::decode(&original[..original.len() / 2]);
        }
        for round in 0..24 {
            let text: String = (0..round.min(40) + 1)
                .map(|_| char::from(32 + (next() % 95) as u8))
                .collect();
            let _ = markdown::render(&text, palette::fg(palette::TEXT), &|_| None);
            let mut feed = fixture::feed();
            for step in feed::steps(&[fixture::bot_post(round, &text, fixture::files(round % 3))]) {
                feed.apply(&step);
            }
            let width = (next() % 80 + 1) as u16;
            let size = ((next() % 900 + 1), (next() % 500 + 1));
            let ctx = layout::Ctx {
                viewer: "Adam",
                width,
                resolve: &|_| None,
                image_size: &|_: (usize, usize)| Some(size),
                font: (10, 20),
                tick: round,
            };
            let _ = layout::layout(&feed, &ctx);
        }
    }
}

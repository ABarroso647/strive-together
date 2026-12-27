mod app;
mod avatars;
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
mod shot;
mod tz;
mod wrap;

use std::io::{Read, stdout};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gym_tracker_bot::sim::{Scenario, scenarios};
use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture, Event as TermEvent};
use ratatui::crossterm::execute;
use ratatui::style::Color;
use ratatui_image::picker::ProtocolType;

use crate::app::App;
use crate::detect::{Decoder, Detection};
use crate::feed::Bot;
use crate::images::Images;
use crate::tz::Zone;

const USAGE: &str = "usage: sim [--list] <scenario> [--speed N] [--all] [--protocol kitty|sixel|iterm2|halfblocks]\n           [--bot-name NAME] [--bot-color #rrggbb] [--bot-avatar TEXT]\n           [--mobile] [--tz ZONE] [--debug-ids]\n           [--shot FILE.png] [--shots DIR] [--gif FILE.gif] [--cols N] [--rows N] [--as NAME]\nnote: Unix-only for interactive play (uses /dev/tty and rustix); does not build on Windows";

#[derive(Debug, PartialEq)]
struct Args {
    list: bool,
    scenario: Option<String>,
    speed: f64,
    all: bool,
    protocol: Option<ProtocolType>,
    bot: BotOverrides,
    shot: Option<std::path::PathBuf>,
    shots: Option<std::path::PathBuf>,
    gif: Option<std::path::PathBuf>,
    cols: Option<u16>,
    rows: Option<u16>,
    mobile: bool,
    tz: Zone,
    debug_ids: bool,
    /// Viewer for headless shots; the scenario's first user when unset.
    viewer: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq)]
struct BotOverrides {
    name: Option<String>,
    color: Option<Color>,
    avatar: Option<String>,
}

impl BotOverrides {
    fn resolve(self, mut bot: Bot) -> Bot {
        if let Some(name) = self.name {
            bot = Bot::named(name);
        }
        if let Some(color) = self.color {
            bot.color = color;
        }
        if let Some(avatar) = self.avatar {
            bot.avatar = avatar;
        }
        bot
    }
}

fn color(value: &str) -> Result<Color, String> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("--bot-color: expected #rrggbb: {value}"));
    }
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(&hex[range], 16).unwrap();
    Ok(Color::Rgb(channel(0..2), channel(2..4), channel(4..6)))
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut parsed = Args {
        list: false,
        scenario: None,
        speed: 1.0,
        all: false,
        protocol: None,
        bot: BotOverrides::default(),
        shot: None,
        shots: None,
        gif: None,
        cols: None,
        rows: None,
        mobile: false,
        tz: Zone::Utc,
        debug_ids: false,
        viewer: None,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--list" => parsed.list = true,
            "--all" => parsed.all = true,
            "--mobile" => parsed.mobile = true,
            "--debug-ids" => parsed.debug_ids = true,
            "--tz" => {
                let value = args.next().ok_or("--tz needs a zone or offset")?;
                parsed.tz = Zone::parse(&value)?;
            }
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
            "--bot-name" => {
                parsed.bot.name = Some(args.next().ok_or("--bot-name needs a value")?);
            }
            "--bot-color" => {
                let value = args.next().ok_or("--bot-color needs a value")?;
                parsed.bot.color = Some(color(&value)?);
            }
            "--bot-avatar" => {
                parsed.bot.avatar = Some(args.next().ok_or("--bot-avatar needs a value")?);
            }
            "--shot" => {
                parsed.shot = Some(args.next().ok_or("--shot needs a file")?.into());
            }
            "--as" => parsed.viewer = Some(args.next().ok_or("--as needs a user name")?),
            "--shots" => {
                parsed.shots = Some(args.next().ok_or("--shots needs a directory")?.into());
            }
            "--gif" => {
                parsed.gif = Some(args.next().ok_or("--gif needs a file")?.into());
            }
            "--cols" => {
                let value = args.next().ok_or("--cols needs a number")?;
                parsed.cols = Some(
                    value
                        .parse::<u16>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| format!("--cols: not a positive number: {value}"))?,
                );
            }
            "--rows" => {
                let value = args.next().ok_or("--rows needs a number")?;
                parsed.rows = Some(
                    value
                        .parse::<u16>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| format!("--rows: not a positive number: {value}"))?,
                );
            }
            flag if flag.starts_with('-') => return Err(format!("unknown flag {flag}")),
            name if parsed.scenario.is_none() => parsed.scenario = Some(name.to_string()),
            extra => return Err(format!("unexpected argument {extra}")),
        }
    }
    if parsed.viewer.is_some() && !parsed.headless() {
        return Err(
            "--as picks the viewer for --shot/--shots/--gif; in the player use /as or Tab".into(),
        );
    }
    Ok(parsed)
}

impl Args {
    fn headless(&self) -> bool {
        self.shot.is_some() || self.shots.is_some() || self.gif.is_some()
    }
}

/// The app a headless capture renders: every event applied, seen by `--as` or the first user.
fn shot_app(scenario: &Scenario, args: &Args) -> Result<App, String> {
    let mut picker = ratatui_image::picker::Picker::halfblocks();
    picker.set_protocol_type(ProtocolType::Halfblocks);
    let sim = (scenario.build)();
    let bot = args
        .bot
        .clone()
        .resolve(Bot::generated(sim.cast().iter().map(|p| p.name())));
    App::new(Box::new(sim), Images::new(picker), 1.0, true, bot)
        .with_name(scenario.name)
        .with_mobile(args.mobile)
        .with_tz(args.tz)
        .with_debug_ids(args.debug_ids)
        .with_viewer(args.viewer.as_deref())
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
    let Some(name) = args.scenario.as_deref() else {
        eprintln!("{USAGE}\n\nscenarios:");
        print_scenarios();
        return ExitCode::from(2);
    };
    let Some(scenario) = scenarios().into_iter().find(|s| s.name == name) else {
        eprintln!("unknown scenario {name}; run `sim --list`");
        return ExitCode::from(2);
    };
    if args.headless() {
        let cols = args.cols.unwrap_or(140);
        let rows = args.rows.unwrap_or(45);
        let mut app = match shot_app(&scenario, &args) {
            Ok(app) => app,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::from(2);
            }
        };
        let now = Instant::now();
        let result = (|| -> std::io::Result<()> {
            if let Some(file) = &args.shot {
                shot::write_png(&app.capture(cols, rows, now), file)?;
            }
            if let Some(dir) = &args.shots {
                for (i, capture) in app.capture_pages(cols, rows, now).iter().enumerate() {
                    shot::write_png(
                        capture,
                        &dir.join(format!("{}-{:02}.png", scenario.name, i + 1)),
                    )?;
                }
            }
            if let Some(file) = &args.gif {
                let frames = app.capture_gif_frames(cols, rows, now, 16);
                let bytes = shot::gif(&frames);
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(file, bytes)?;
            }
            Ok(())
        })();
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("sim: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let Detection::Picker(mut picker) = detect::detect() else {
        return ExitCode::from(130);
    };
    if let Some(protocol) = args.protocol {
        picker.set_protocol_type(protocol);
    }
    picker.set_background_color(Some(image::Rgba([
        palette::BG_RGB[0],
        palette::BG_RGB[1],
        palette::BG_RGB[2],
        0xff,
    ])));
    let mut terminal = ratatui::init();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        ratatui::restore();
        previous_hook(info);
    }));
    let _ = execute!(stdout(), EnableMouseCapture);
    let sim = (scenario.build)();
    let bot = args
        .bot
        .resolve(Bot::generated(sim.cast().iter().map(|p| p.name())));
    let mut app = App::new(
        Box::new(sim),
        Images::new(picker),
        args.speed,
        args.all,
        bot,
    )
    .with_name(scenario.name)
    .with_mobile(args.mobile)
    .with_tz(args.tz)
    .with_debug_ids(args.debug_ids);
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
        let (mut tty, mut buf) = (&tty, [0u8; 1024]);
        loop {
            match tty.read(&mut buf) {
                Ok(0) => break,
                Ok(n) if tx.send(buf[..n].to_vec()).is_ok() => {}
                Ok(_) => break,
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
    let mut decoder = Decoder::default();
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

    #[test]
    fn shots_view_the_channel_as_the_chosen_user() {
        use gym_tracker_bot::core::loa::{CANCEL_LABEL, POST_VOTE_LABEL};

        let scenario = scenarios()
            .into_iter()
            .find(|s| s.name == "loa-prompt")
            .unwrap();
        let cast: Vec<String> = (scenario.build)()
            .cast()
            .iter()
            .map(|p| p.name().to_string())
            .collect();
        let shot = |viewer: Option<&str>| {
            let mut line = vec!["loa-prompt", "--shot", "unused.png"];
            line.extend(viewer.map(|name| ["--as", name]).into_iter().flatten());
            let args = parse_args(line.into_iter().map(String::from)).unwrap();
            shot_app(&scenario, &args)
                .unwrap()
                .capture(140, 45, Instant::now())
        };
        let labels = |viewer: Option<&str>| -> Vec<(String, [u8; 3])> {
            shot(viewer)
                .buttons
                .into_iter()
                .map(|b| (b.label, b.color))
                .collect()
        };
        assert!(labels(None).is_empty(), "default viewer sees no prompt");
        let (success, secondary, primary) = (
            palette::rgb(palette::BUTTON_SUCCESS),
            palette::rgb(palette::BUTTON_SECONDARY),
            palette::rgb(palette::BUTTON_PRIMARY),
        );
        assert_eq!(
            labels(Some(&cast[1])),
            [
                (POST_VOTE_LABEL.to_string(), success),
                (CANCEL_LABEL.to_string(), secondary)
            ]
        );
        let weeks = labels(Some(&cast[2]));
        assert_eq!(
            weeks.iter().map(|b| b.1).collect::<Vec<_>>(),
            [success, primary, secondary],
            "rollover-day prompt: extra week, just the asked weeks, cancel"
        );
        assert_eq!(weeks[2].0, CANCEL_LABEL);
        assert!(labels(Some(&cast[3])).is_empty(), "no prompt of their own");
        let unknown = parse("loa-prompt --shot x.png --as nobody").unwrap();
        assert!(shot_app(&scenario, &unknown).is_err());
        assert!(
            parse("loa-prompt --as somebody").is_err(),
            "--as needs a shot"
        );
    }

    fn parse(line: &str) -> Result<Args, String> {
        parse_args(line.split_whitespace().map(String::from))
    }

    #[test]
    fn input_wait_cli_and_fuzz_cases() {
        let ms = Duration::from_millis;
        assert_eq!(
            (input_wait(true, ms(0)), input_wait(false, ms(3))),
            (ms(25), ms(3))
        );
        let args = parse("--all season-end --speed 2 --protocol sixel").unwrap();
        assert_eq!(
            (args.list, args.scenario.as_deref(), args.speed),
            (false, Some("season-end"), 2.0)
        );
        assert_eq!((args.all, args.protocol), (true, Some(ProtocolType::Sixel)));
        assert_eq!(args.bot, BotOverrides::default());
        let custom = parse_args(
            [
                "season-end",
                "--bot-name",
                "Tester Bot",
                "--bot-color",
                "#123456",
                "--bot-avatar",
                "TB",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        assert_eq!(
            custom.bot,
            BotOverrides {
                name: Some("Tester Bot".into()),
                color: Some(Color::Rgb(0x12, 0x34, 0x56)),
                avatar: Some("TB".into()),
            }
        );
        assert_eq!(
            parse("x --bot-color AABBCC").unwrap().bot.color,
            Some(Color::Rgb(0xaa, 0xbb, 0xcc))
        );
        let base = Bot::named("Base Bot");
        assert_eq!(BotOverrides::default().resolve(base.clone()), base);
        let resolved = BotOverrides {
            name: Some("Tester Bot".into()),
            color: Some(Color::Rgb(1, 2, 3)),
            avatar: Some("TB".into()),
        }
        .resolve(base.clone());
        assert_eq!(
            resolved,
            Bot {
                name: "Tester Bot".into(),
                color: Color::Rgb(1, 2, 3),
                avatar: "TB".into(),
            }
        );
        let color_only = BotOverrides {
            color: Some(Color::Rgb(4, 5, 6)),
            ..Default::default()
        }
        .resolve(base.clone());
        assert_eq!(
            (color_only.name, color_only.avatar),
            (base.name.clone(), base.avatar.clone())
        );
        let named = BotOverrides {
            name: Some("Tester Bot".into()),
            ..Default::default()
        }
        .resolve(base);
        assert_eq!(
            (named.name.as_str(), named.avatar.as_str()),
            ("Tester Bot", "TB")
        );
        assert_eq!(
            parse("--protocol kitty --list").unwrap().protocol,
            Some(ProtocolType::Kitty)
        );
        let shots =
            parse("season-end --shot out.png --shots shots --gif scroll.gif --cols 100 --rows 30")
                .unwrap();
        assert_eq!(shots.shot, Some("out.png".into()));
        assert_eq!(shots.shots, Some("shots".into()));
        assert_eq!(shots.gif, Some("scroll.gif".into()));
        assert_eq!((shots.cols, shots.rows), (Some(100), Some(30)));
        let view = parse("season-end --mobile --debug-ids --tz -05:00").unwrap();
        assert!(view.mobile && view.debug_ids);
        assert_eq!(view.tz, Zone::parse("-05:00").unwrap());
        assert_eq!(
            parse("x --tz America/New_York").unwrap().tz,
            Zone::parse("America/New_York").unwrap()
        );
        for bad in [
            "x --speed 0",
            "x y",
            "x --fast",
            "x --speed -1",
            "x --protocol vt100",
            "--speed",
            "x --bot-color red",
            "x --bot-color #12345",
            "x --bot-color",
            "x --bot-name",
            "x --bot-avatar",
            "x --shot",
            "x --shots",
            "x --gif",
            "x --cols 0",
            "x --rows nope",
            "x --tz Mars/Base",
            "x --tz",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let mut rng = Mulberry32::new(0x1234_5678);
        let mut next = || (rng.next_f64() * 4_294_967_295.0) as u32;
        let check = |bytes: &[u8]| {
            let whole = fixture::decode_parts(&[bytes]);
            for split in 0..=bytes.len() {
                let mut decoder = Decoder::default();
                let mut got = decoder.feed(&bytes[..split]);
                got.extend(decoder.feed(&bytes[split..]));
                got.extend(decoder.flush());
                assert_eq!(got, whole, "split {split} of {bytes:?}");
            }
        };
        for bytes in [
            &b"\x1b[A"[..],
            b"\x1b[<64;1;1M",
            "é🔥".as_bytes(),
            b"\x1b_Gi=31;OK\x1b\\\x1b[?62;4c\x1b]0;t\x07",
            b"\x1b[\x1b[A",
            b"\xc3\x1b[A",
        ] {
            check(bytes);
        }
        for _ in 0..4 {
            check(
                &(0..(next() % 40) as usize)
                    .map(|_| next() as u8)
                    .collect::<Vec<_>>(),
            );
        }
        for original in [
            fixture::gif(20, 20, &[(0, 20), (120, 40)]),
            fixture::png(40, 20),
        ] {
            assert!(media::decode(&original).is_ok());
            let step = (original.len() / 16).max(1);
            for i in (0..original.len()).step_by(step) {
                let mut bad = original.clone();
                bad[i] ^= 0x5a;
                let _ = media::decode(&bad);
            }
            let _ = media::decode(&original[..original.len() / 2]);
        }
    }

    #[test]
    fn generated_bot_identity_follows_the_seeded_cast() {
        use gym_tracker_bot::sim::Sim;

        let identity = |seed| {
            let sim = Sim::new(seed, 4, &[0]);
            Bot::generated(sim.cast().iter().map(|p| p.name()))
        };
        let demo = identity(0x5EED_2026);
        assert_eq!(demo, identity(0x5EED_2026));
        assert!(
            demo.name.ends_with(" Bot") && demo.name.contains('-'),
            "{}",
            demo.name
        );
        assert_eq!(demo.color, crate::palette::NAME);
        assert_eq!(demo.avatar.len(), 2);
        assert!(demo.avatar.chars().all(|c| c.is_ascii_uppercase()));
        assert_ne!(demo, identity(7));
    }
}

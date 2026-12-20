mod app;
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

use std::io::stdout;
use std::process::ExitCode;
use std::time::Instant;

use gym_tracker_bot::sim::scenarios;
use ratatui::crossterm::event::{self, DisableMouseCapture, EnableMouseCapture};
use ratatui::crossterm::execute;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use ratatui_image::picker::{Picker, ProtocolType};

use crate::app::App;
use crate::images::Images;

const USAGE: &str =
    "usage: sim [--list] <scenario> [--speed N] [--all] [--protocol kitty|sixel|iterm2|halfblocks]";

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

fn list() {
    for scenario in scenarios() {
        println!("{:<24} {}", scenario.name, scenario.about);
    }
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if args.list {
        list();
        return ExitCode::SUCCESS;
    }
    let Some(name) = args.scenario else {
        eprintln!("{USAGE}\n\nscenarios:");
        list();
        return ExitCode::from(2);
    };
    let Some(scenario) = scenarios().into_iter().find(|s| s.name == name) else {
        eprintln!("unknown scenario {name}; run `sim --list`");
        return ExitCode::from(2);
    };
    let driver = (scenario.build)();

    let mut terminal = ratatui::init();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture);
        ratatui::restore();
        previous_hook(info);
    }));
    let mut picker = Picker::from_query_stdio_with_options(QueryStdioOptions {
        kitty_compression: true,
        ..QueryStdioOptions::default()
    })
    .unwrap_or_else(|_| Picker::halfblocks());
    if let Some(protocol) = args.protocol {
        picker.set_protocol_type(protocol);
    }
    picker.set_background_color(Some(image::Rgba([0x31, 0x33, 0x38, 0xff])));
    let _ = execute!(stdout(), EnableMouseCapture);

    let mut app = App::new(driver, Images::new(picker), args.speed, args.all);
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

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> std::io::Result<()> {
    while !app.quit {
        let now = Instant::now();
        app.update(now);
        if app.needs_clear() {
            terminal.clear()?;
        }
        terminal.draw(|frame| app.draw(frame, now))?;
        let timeout = app.next_wake().saturating_duration_since(Instant::now());
        if event::poll(timeout)? {
            app.handle(event::read()?);
            while event::poll(std::time::Duration::ZERO)? {
                app.handle(event::read()?);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Args, String> {
        parse_args(line.split_whitespace().map(String::from))
    }

    #[test]
    fn parses_flags_in_any_order() {
        assert_eq!(
            parse("--speed 2 season-end --all --protocol sixel"),
            Ok(Args {
                list: false,
                scenario: Some("season-end".into()),
                speed: 2.0,
                all: true,
                protocol: Some(ProtocolType::Sixel),
            })
        );
    }

    #[test]
    fn rejects_bad_values() {
        assert!(parse("x --speed 0").is_err());
        assert!(parse("x --protocol vt100").is_err());
        assert!(parse("x y").is_err());
        assert!(parse("x --fast").is_err());
    }
}

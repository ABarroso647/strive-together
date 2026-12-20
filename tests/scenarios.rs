use std::fmt::Write;
use std::path::PathBuf;

use gym_tracker_bot::sim::{Author, Event, scenarios};
use sha2::{Digest, Sha256};

fn transcript(events: &[Event]) -> String {
    let mut out = String::new();
    for event in events {
        match event {
            Event::Clock(at) => writeln!(out, "clock {}", at.format("%a %Y-%m-%d %H:%M:%S UTC")),
            Event::Command { user, line } => writeln!(out, "{} used {}", user, line),
            Event::Post { id, author, post } => {
                let author = match author {
                    Author::Bot => "bot".to_string(),
                    Author::User(name) => name.clone(),
                };
                writeln!(out, "#{} {}:", id, author).unwrap();
                for line in post.content.lines() {
                    writeln!(out, "    | {}", line).unwrap();
                }
                for file in &post.files {
                    writeln!(
                        out,
                        "    file {} {} bytes sha256:{:x}",
                        file.name,
                        file.bytes.len(),
                        Sha256::digest(&file.bytes)
                    )
                    .unwrap();
                }
                if !post.react_with.is_empty() {
                    writeln!(out, "    bot reacts {}", post.react_with.join(" ")).unwrap();
                }
                Ok(())
            }
            Event::Reaction {
                user,
                emoji,
                post_id,
                added,
            } => {
                let verb = if *added { "added" } else { "removed" };
                writeln!(out, "{} {} {} on #{}", user, verb, emoji, post_id)
            }
            Event::Ephemeral { user, text } => {
                writeln!(out, "only {} sees:", user).unwrap();
                for line in text.lines() {
                    writeln!(out, "    | {}", line).unwrap();
                }
                Ok(())
            }
        }
        .unwrap();
    }
    out
}

fn snapshot_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{}.txt", name))
}

#[test]
fn scenarios_match_snapshots() {
    let update = std::env::var_os("UPDATE_SNAPSHOTS").is_some();
    let mut mismatched = Vec::new();

    for scenario in scenarios() {
        let first = transcript((scenario.build)().history());
        let second = transcript((scenario.build)().history());
        assert_eq!(first, second, "{} is not deterministic", scenario.name);

        let path = snapshot_path(scenario.name);
        if update {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &first).unwrap();
            continue;
        }
        let expected = std::fs::read_to_string(&path).unwrap_or_default();
        if expected != first {
            mismatched.push(format!(
                "--- {} (expected)\n{}\n--- {} (actual)\n{}",
                path.display(),
                expected,
                scenario.name,
                first
            ));
        }
    }

    assert!(
        mismatched.is_empty(),
        "snapshots differ (rerun with UPDATE_SNAPSHOTS=1 to accept):\n{}",
        mismatched.join("\n")
    );
}

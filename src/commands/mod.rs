// Command modules - one per tracker type
pub mod gym;

use crate::{Data, Error};

/// Register all commands
pub fn commands() -> Vec<poise::Command<Data, Error>> {
    vec![
        gym::gym(),
        // Future: calories::calories(),
    ]
}

#[cfg(test)]
mod tests {
    use std::ops::RangeInclusive;

    use serde_json::Value;

    const NAME_CHARS: RangeInclusive<usize> = 1..=32;
    const DESCRIPTION_CHARS: RangeInclusive<usize> = 1..=100;
    const MAX_OPTIONS: usize = 25;
    const MAX_CHOICES: usize = 25;

    fn items(item: &Value, key: &str) -> Vec<Value> {
        item[key].as_array().cloned().unwrap_or_default()
    }

    fn chars(item: &Value, key: &str) -> usize {
        item[key].as_str().map_or(0, |s| s.chars().count())
    }

    /// Checks `item` and its options against Discord's limits; returns how many items it checked.
    fn check(path: &str, item: &Value, problems: &mut Vec<String>) -> usize {
        let name = item["name"].as_str().unwrap_or_default();
        let path = format!("{path} {name}");
        let valid_char = |c: char| c == '-' || c == '_' || c.is_lowercase() || c.is_numeric();
        if !NAME_CHARS.contains(&name.chars().count()) || !name.chars().all(valid_char) {
            problems.push(format!("{path}: invalid name"));
        }
        let description = chars(item, "description");
        if !DESCRIPTION_CHARS.contains(&description) {
            problems.push(format!("{path}: description has {description} characters"));
        }
        let choices = items(item, "choices");
        if choices.len() > MAX_CHOICES {
            problems.push(format!("{path}: {} choices", choices.len()));
        }
        for choice in &choices {
            if !DESCRIPTION_CHARS.contains(&chars(choice, "name")) {
                problems.push(format!("{path}: choice name {}", choice["name"]));
            }
        }
        let options = items(item, "options");
        if options.len() > MAX_OPTIONS {
            problems.push(format!("{path}: {} options", options.len()));
        }
        1 + options
            .iter()
            .map(|option| check(&path, option, problems))
            .sum::<usize>()
    }

    #[test]
    fn registered_commands_fit_discord_limits() {
        let commands = poise::builtins::create_application_commands(&super::commands());
        let payload = serde_json::to_value(&commands).unwrap();
        let mut problems = Vec::new();
        let checked: usize = payload
            .as_array()
            .unwrap()
            .iter()
            .map(|command| check("/", command, &mut problems))
            .sum();
        assert!(checked > commands.len(), "options were not walked");
        assert!(problems.is_empty(), "{problems:#?}");
    }
}

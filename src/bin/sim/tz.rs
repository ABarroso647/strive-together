use chrono::{DateTime, FixedOffset, Offset, Utc};
use chrono_tz::Tz;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Utc,
    Fixed(FixedOffset),
    Named(Tz),
}

impl Default for Zone {
    fn default() -> Self {
        Self::Utc
    }
}

impl Zone {
    pub fn parse(value: &str) -> Result<Self, String> {
        let text = value.trim();
        if text.eq_ignore_ascii_case("utc") || text.eq_ignore_ascii_case("z") {
            return Ok(Self::Utc);
        }
        let rest = text
            .strip_prefix("UTC")
            .or_else(|| text.strip_prefix("GMT"))
            .unwrap_or(text);
        if let Some(digits) = rest.strip_prefix(['+', '-']) {
            let negative = rest.starts_with('-');
            let (hours, minutes) = match digits.split_once(':') {
                Some((h, m)) => (h, m),
                None if digits.len() > 2 => digits.split_at(2),
                None => (digits, "0"),
            };
            let h: i32 = hours
                .parse()
                .map_err(|_| format!("--tz: invalid offset {value}"))?;
            let m: i32 = minutes
                .parse()
                .map_err(|_| format!("--tz: invalid offset {value}"))?;
            if h > 14 || m > 59 {
                return Err(format!("--tz: offset out of range {value}"));
            }
            let minutes = (h * 60 + m) * if negative { -1 } else { 1 };
            return FixedOffset::east_opt(minutes * 60)
                .map(Self::Fixed)
                .ok_or_else(|| format!("--tz: invalid offset {value}"));
        }
        text.parse::<Tz>()
            .map(Self::Named)
            .map_err(|_| format!("--tz: unknown zone {value}"))
    }

    pub fn fixed(self, at: DateTime<Utc>) -> FixedOffset {
        match self {
            Self::Utc => FixedOffset::east_opt(0).unwrap(),
            Self::Fixed(offset) => offset,
            Self::Named(tz) => at.with_timezone(&tz).offset().fix(),
        }
    }

    pub fn dt(self, at: DateTime<Utc>) -> DateTime<FixedOffset> {
        at.with_timezone(&self.fixed(at))
    }

    pub fn suffix(self, at: DateTime<Utc>) -> String {
        match self {
            Self::Utc => "UTC".into(),
            Self::Fixed(offset) => format!("UTC{offset}"),
            Self::Named(tz) => at.with_timezone(&tz).format("%Z").to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parses_offsets_and_names_and_formats() {
        let at = Utc.with_ymd_and_hms(2026, 12, 20, 12, 5, 0).unwrap();
        assert_eq!(Zone::parse("UTC").unwrap(), Zone::Utc);
        let five = Zone::parse("-05:00").unwrap();
        assert_eq!(five.dt(at).format("%H:%M").to_string(), "07:05");
        assert_eq!(five.suffix(at), "UTC-05:00");
        assert_eq!(
            Zone::parse("-5")
                .unwrap()
                .dt(at)
                .format("%H:%M")
                .to_string(),
            "07:05"
        );
        assert_eq!(
            Zone::parse("+02:30")
                .unwrap()
                .dt(at)
                .format("%H:%M")
                .to_string(),
            "14:35"
        );
        let ny = Zone::parse("America/New_York").unwrap();
        assert_eq!(ny.dt(at).format("%H:%M").to_string(), "07:05");
        assert_eq!(ny.suffix(at), "EST");
        assert!(Zone::parse("Mars/Olympus").is_err());
        assert!(Zone::parse("+15:00").is_err());
    }
}

//! `--trim` grammar (spec §6.1). Item-dependent trim rules (clamping to the
//! duration, the one-item rule) belong to resolution and are not here.

use std::str::FromStr;

use crate::error::InvalidValue;

const EXPECTED: &str =
    "expected START-END, START- or -END with times as seconds, MM:SS or H:MM:SS, optionally .fff";

/// Requested trim bounds in milliseconds. At least one bound is present, and
/// when both are present `start < end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrimSpec {
    start_ms: Option<u64>,
    end_ms: Option<u64>,
}

impl TrimSpec {
    pub const fn start_ms(&self) -> Option<u64> {
        self.start_ms
    }

    pub const fn end_ms(&self) -> Option<u64> {
        self.end_ms
    }
}

impl FromStr for TrimSpec {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidValue::new("--trim", text, EXPECTED);
        // Times never contain '-', so the first '-' is the separator.
        let (start, end) = text.split_once('-').ok_or_else(invalid)?;
        let start_ms = parse_optional_time(start).ok_or_else(invalid)?;
        let end_ms = parse_optional_time(end).ok_or_else(invalid)?;
        match (start_ms, end_ms) {
            (None, None) => Err(invalid()),
            (Some(start_ms), Some(end_ms)) if start_ms >= end_ms => Err(InvalidValue::new(
                "--trim",
                text,
                "START must be less than END",
            )),
            _ => Ok(Self { start_ms, end_ms }),
        }
    }
}

/// `Some(None)` for an omitted bound, `Some(Some(ms))` for a valid time,
/// `None` for an invalid time.
fn parse_optional_time(text: &str) -> Option<Option<u64>> {
    if text.is_empty() {
        Some(None)
    } else {
        parse_time_ms(text).map(Some)
    }
}

fn parse_time_ms(text: &str) -> Option<u64> {
    let (whole, fraction_ms) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, parse_fraction_ms(fraction)?),
        None => (text, 0),
    };
    let mut parts = whole.split(':');
    let first = parts.next()?;
    let second = parts.next();
    let third = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let seconds = match (second, third) {
        (None, _) => parse_digits(first)?,
        // Leading minutes may be one or two digits (`2:17`, `02:17`);
        // minutes after hours must be two digits.
        (Some(seconds), None) => {
            parse_leading_minutes(first)? * 60 + parse_two_digit_below_60(seconds)?
        }
        (Some(minutes), Some(seconds)) => parse_digits(first)?.checked_mul(3_600)?.checked_add(
            parse_two_digit_below_60(minutes)? * 60 + parse_two_digit_below_60(seconds)?,
        )?,
    };
    seconds.checked_mul(1_000)?.checked_add(fraction_ms)
}

fn parse_digits(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_leading_minutes(text: &str) -> Option<u64> {
    if !(1..=2).contains(&text.len()) {
        return None;
    }
    parse_digits(text).filter(|&value| value < 60)
}

fn parse_two_digit_below_60(text: &str) -> Option<u64> {
    if text.len() != 2 {
        return None;
    }
    parse_digits(text).filter(|&value| value < 60)
}

/// One to three fractional digits, scaled to milliseconds (".5" → 500).
fn parse_fraction_ms(text: &str) -> Option<u64> {
    if !(1..=3).contains(&text.len()) {
        return None;
    }
    let value = parse_digits(text)?;
    let scale = 10u64.pow(3 - text.len() as u32);
    Some(value * scale)
}

#[cfg(test)]
mod tests {
    use super::TrimSpec;

    fn trim(text: &str) -> (Option<u64>, Option<u64>) {
        let spec: TrimSpec = text.parse().unwrap();
        (spec.start_ms(), spec.end_ms())
    }

    #[test]
    fn accepts_every_time_form() {
        assert_eq!(trim("2:17-8:24"), (Some(137_000), Some(504_000)));
        assert_eq!(trim("02:17-1:00:00"), (Some(137_000), Some(3_600_000)));
        assert_eq!(trim("137-504"), (Some(137_000), Some(504_000)));
        assert_eq!(trim("1.5-2.25"), (Some(1_500), Some(2_250)));
        assert_eq!(trim("10:00:00.123-"), (Some(36_000_123), None));
    }

    #[test]
    fn either_bound_may_be_omitted() {
        assert_eq!(trim("2:17-"), (Some(137_000), None));
        assert_eq!(trim("-8:24"), (None, Some(504_000)));
    }

    #[test]
    fn rejects_bad_grammar() {
        for text in [
            "-",
            "",
            "2:17",
            "1:99-2:00",
            "60:00-61:00",
            "1.2345-2",
            "1:2-3",
            "a-b",
            "1--2",
            "123:00-124:00",
            "1:5:00-2:00:00",
        ] {
            assert!(text.parse::<TrimSpec>().is_err(), "accepted {text:?}");
        }
    }

    #[test]
    fn start_must_be_before_end() {
        let error = "8:24-2:17".parse::<TrimSpec>().unwrap_err();
        assert!(error.to_string().ends_with("START must be less than END"));
        assert!("5-5".parse::<TrimSpec>().is_err());
    }
}

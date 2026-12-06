//! `--jobs`, `--retries` and `--limit-rate` values (spec §8).

use std::str::FromStr;

use crate::error::InvalidValue;

/// Parallel downloads, 1–8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Jobs(u8);

impl Jobs {
    pub const DEFAULT: Self = Self(3);

    pub const fn get(self) -> u8 {
        self.0
    }
}

impl FromStr for Jobs {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_small_int(text)
            .filter(|count| (1..=8).contains(count))
            .map(Self)
            .ok_or_else(|| InvalidValue::new("jobs", text, "expected an integer from 1 to 8"))
    }
}

/// Network retries after the first attempt, 0–10.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retries(u8);

impl Retries {
    pub const DEFAULT: Self = Self(3);

    pub const fn get(self) -> u8 {
        self.0
    }
}

impl FromStr for Retries {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_small_int(text)
            .filter(|count| *count <= 10)
            .map(Self)
            .ok_or_else(|| InvalidValue::new("retries", text, "expected an integer from 0 to 10"))
    }
}

fn parse_small_int(text: &str) -> Option<u8> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Total media bytes per second across all jobs; zero means unlimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RateLimit(u64);

impl RateLimit {
    pub const UNLIMITED: Self = Self(0);

    /// `None` when unlimited.
    pub const fn bytes_per_second(self) -> Option<u64> {
        if self.0 == 0 { None } else { Some(self.0) }
    }

    /// Limit for one job slot (§8.1): the total split evenly over the slots,
    /// never below 1 KiB/s. A slot's unused share is not lent to others,
    /// because each slot is a separate engine process with its own cap.
    pub fn per_slot(self, jobs: Jobs) -> Option<u64> {
        self.bytes_per_second()
            .map(|total| (total / u64::from(jobs.get())).max(1_024))
    }
}

impl FromStr for RateLimit {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || {
            InvalidValue::new(
                "rate",
                text,
                "expected an integer with optional K, M or G suffix, e.g. 800K or 5M",
            )
        };
        let (digits, multiplier): (&str, u64) = match text.as_bytes().last() {
            // The suffix is one ASCII byte, so slicing it off is on a char boundary.
            Some(b'K') => (&text[..text.len() - 1], 1 << 10),
            Some(b'M') => (&text[..text.len() - 1], 1 << 20),
            Some(b'G') => (&text[..text.len() - 1], 1 << 30),
            _ => (text, 1),
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        let value: u64 = digits.parse().map_err(|_| invalid())?;
        value.checked_mul(multiplier).map(Self).ok_or_else(invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_range() {
        assert_eq!("1".parse::<Jobs>().map(Jobs::get), Ok(1));
        assert_eq!("8".parse::<Jobs>().map(Jobs::get), Ok(8));
        for text in ["0", "9", "-1", "", "three"] {
            assert!(text.parse::<Jobs>().is_err(), "accepted {text:?}");
        }
    }

    #[test]
    fn retries_range() {
        assert_eq!("0".parse::<Retries>().map(Retries::get), Ok(0));
        assert_eq!("10".parse::<Retries>().map(Retries::get), Ok(10));
        assert!("11".parse::<Retries>().is_err());
    }

    #[test]
    fn rate_units_are_powers_of_1024() {
        assert_eq!("0".parse::<RateLimit>().unwrap().bytes_per_second(), None);
        assert_eq!(
            "800K".parse::<RateLimit>().unwrap().bytes_per_second(),
            Some(819_200)
        );
        assert_eq!(
            "5M".parse::<RateLimit>().unwrap().bytes_per_second(),
            Some(5_242_880)
        );
        assert_eq!(
            "1G".parse::<RateLimit>().unwrap().bytes_per_second(),
            Some(1_073_741_824)
        );
    }

    #[test]
    fn rate_rejects_bad_text_and_overflow() {
        for text in [
            "",
            "K",
            "5m",
            "5MB",
            "-5",
            "1.5M",
            "99999999999999999999G",
            "18446744073709551615K",
        ] {
            assert!(text.parse::<RateLimit>().is_err(), "accepted {text:?}");
        }
    }

    #[test]
    fn per_slot_splits_total_with_floor() {
        let jobs: Jobs = "4".parse().unwrap();
        assert_eq!(
            "4M".parse::<RateLimit>().unwrap().per_slot(jobs),
            Some(1_048_576)
        );
        assert_eq!(
            "2K".parse::<RateLimit>().unwrap().per_slot(jobs),
            Some(1_024)
        );
        assert_eq!(RateLimit::UNLIMITED.per_slot(jobs), None);
    }
}

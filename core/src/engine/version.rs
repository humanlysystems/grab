//! Engine version lines and the oldest versions grab supports.

use std::borrow::Cow;
use std::fmt;

use super::EnginePart;

/// A version as the program reports it, plus a comparable key when the text
/// has a recognisable numeric form. Date versions (yt-dlp) use
/// `[year, month, day]`; dotted versions use `[major, minor, patch]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    text: Cow<'static, str>,
    key: Option<[u32; 3]>,
}

/// How a found version compares with the supported minimum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Supported,
    TooOld,
    /// Development builds such as `ffmpeg version N-118000-g…` carry no number.
    Unknown,
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

/// Reads the version from the first line of `--version` / `-version` output.
/// `None` means the output is not that part's version line at all.
pub fn parse_version(part: EnginePart, output: &str) -> Option<Version> {
    let line = output.lines().next()?.trim();
    let token = match part {
        EnginePart::YtDlp => line,
        EnginePart::Ffmpeg => first_word(line.strip_prefix("ffmpeg version ")?),
        EnginePart::Ffprobe => first_word(line.strip_prefix("ffprobe version ")?),
        EnginePart::Deno => first_word(line.strip_prefix("deno ")?),
    };
    let key = match part {
        // yt-dlp prints only its version, so anything else is not a version line.
        EnginePart::YtDlp => Some(numeric_key(token).filter(|_| is_date_version(token))?),
        EnginePart::Ffmpeg | EnginePart::Ffprobe => {
            numeric_key(token.strip_prefix('n').unwrap_or(token))
        }
        EnginePart::Deno => Some(numeric_key(token)?),
    };
    // copy: cold path, one short string per engine part and run
    (!token.is_empty()).then(|| Version {
        text: Cow::Owned(token.to_owned()),
        key,
    })
}

/// Oldest version grab works with. yt-dlp 2026.06.09 is the release that
/// requires Deno 2.3.0; ffmpeg 6.0 has every encoder and filter grab uses.
pub fn minimum(part: EnginePart) -> Version {
    let (text, key) = match part {
        EnginePart::YtDlp => ("2026.06.09", [2026, 6, 9]),
        EnginePart::Ffmpeg | EnginePart::Ffprobe => ("6.0", [6, 0, 0]),
        EnginePart::Deno => ("2.3.0", [2, 3, 0]),
    };
    Version {
        text: Cow::Borrowed(text),
        key: Some(key),
    }
}

pub fn support(part: EnginePart, version: &Version) -> Support {
    match (version.key, minimum(part).key) {
        (Some(found), Some(needed)) if found >= needed => Support::Supported,
        (Some(_), _) => Support::TooOld,
        (None, _) => Support::Unknown,
    }
}

fn first_word(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or("")
}

/// `YYYY.MM.DD` with an optional fourth numeric part.
fn is_date_version(token: &str) -> bool {
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    token.split('.').next().is_some_and(|year| year.len() == 4)
        && matches!(token.split('.').count(), 3 | 4)
        && token.split('.').all(is_number)
}

/// Leading `MAJOR[.MINOR[.PATCH]]`; stops at the first non-numeric part, so
/// `7.1.1-1ubuntu1` reads as 7.1.1.
fn numeric_key(token: &str) -> Option<[u32; 3]> {
    let mut key = [0; 3];
    let mut found = 0;
    for (slot, part) in key.iter_mut().zip(token.split('.')) {
        let digits_end = part
            .bytes()
            .position(|byte| !byte.is_ascii_digit())
            .unwrap_or(part.len());
        let Ok(value) = part[..digits_end].parse() else {
            break;
        };
        *slot = value;
        found += 1;
        if digits_end < part.len() {
            break;
        }
    }
    (found > 0).then_some(key)
}

#[cfg(test)]
mod tests {
    use super::{Support, minimum, parse_version, support};
    use crate::engine::EnginePart::{Deno, Ffmpeg, Ffprobe, YtDlp};

    fn shown(part: crate::engine::EnginePart, output: &str) -> String {
        parse_version(part, output).unwrap().to_string()
    }

    #[test]
    fn reads_each_part_version_line() {
        assert_eq!(shown(YtDlp, "2026.12.06\n"), "2026.12.06");
        assert_eq!(shown(YtDlp, "2026.06.09.232338"), "2026.06.09.232338");
        assert_eq!(
            shown(
                Ffmpeg,
                "ffmpeg version 9.1 Copyright (c) 2000-2026\nbuilt with"
            ),
            "9.1"
        );
        assert_eq!(
            shown(Ffmpeg, "ffmpeg version n7.1.1-1ubuntu1 Copyright"),
            "n7.1.1-1ubuntu1"
        );
        assert_eq!(shown(Ffprobe, "ffprobe version 6.0 Copyright"), "6.0");
        assert_eq!(
            shown(
                Deno,
                "deno 2.3.1 (stable, release, aarch64-apple-darwin)\nv8 13"
            ),
            "2.3.1"
        );
    }

    #[test]
    fn rejects_output_that_is_not_a_version_line() {
        assert!(parse_version(YtDlp, "Usage: yt-dlp [OPTIONS]").is_none());
        assert!(parse_version(Ffmpeg, "ffprobe version 6.0").is_none());
        assert!(parse_version(Deno, "").is_none());
    }

    #[test]
    fn compares_against_the_minimum() {
        let check = |part, output| support(part, &parse_version(part, output).unwrap());
        assert_eq!(check(YtDlp, "2026.06.09"), Support::Supported);
        assert_eq!(check(YtDlp, "2026.12.06"), Support::Supported);
        assert_eq!(check(YtDlp, "2026.06.08"), Support::TooOld);
        assert_eq!(
            check(Ffmpeg, "ffmpeg version n7.1.1-1ubuntu1"),
            Support::Supported
        );
        assert_eq!(
            check(Ffmpeg, "ffmpeg version 5.1.6 Copyright"),
            Support::TooOld
        );
        assert_eq!(check(Deno, "deno 2.2.12 (stable)"), Support::TooOld);
        assert_eq!(check(Deno, "deno 2.3.0 (stable)"), Support::Supported);
    }

    #[test]
    fn development_builds_have_an_unknown_version() {
        let version = parse_version(Ffmpeg, "ffmpeg version N-118000-g1234abcd Copyright").unwrap();
        assert_eq!(version.to_string(), "N-118000-g1234abcd");
        assert_eq!(support(Ffmpeg, &version), Support::Unknown);
    }

    #[test]
    fn minimums_display_as_versions() {
        assert_eq!(minimum(YtDlp).to_string(), "2026.06.09");
        assert_eq!(minimum(Ffmpeg).to_string(), "6.0");
        assert_eq!(minimum(Deno).to_string(), "2.3.0");
    }
}

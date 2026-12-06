//! yt-dlp error text → failure code (spec §8.5).
//!
//! The engine reports failures only as English text. The table is matched
//! in order, so more specific phrases come first ("Private video. Sign in…"
//! is `private`, not `login_required`).

use crate::media::FailureCode;

const PHRASES: &[(&str, FailureCode)] = &[
    ("no space left on device", FailureCode::DiskFull),
    ("unsupported url", FailureCode::UnsupportedUrl),
    ("private video", FailureCode::Private),
    ("video is private", FailureCode::Private),
    ("account is private", FailureCode::Private),
    ("drm protected", FailureCode::DrmProtected),
    ("drm-protected", FailureCode::DrmProtected),
    ("not available in your country", FailureCode::GeoBlocked),
    (
        "not made this video available in your country",
        FailureCode::GeoBlocked,
    ),
    ("geo restrict", FailureCode::GeoBlocked),
    ("geo-restrict", FailureCode::GeoBlocked),
    ("not available from your location", FailureCode::GeoBlocked),
    ("sign in", FailureCode::LoginRequired),
    ("log in", FailureCode::LoginRequired),
    ("login required", FailureCode::LoginRequired),
    ("registered users", FailureCode::LoginRequired),
    ("requires authentication", FailureCode::LoginRequired),
    ("use --cookies", FailureCode::LoginRequired),
    ("members-only", FailureCode::LoginRequired),
    ("premieres in", FailureCode::Unavailable),
    ("live event will begin", FailureCode::Unavailable),
    ("is offline", FailureCode::Unavailable),
    ("video unavailable", FailureCode::Unavailable),
    ("has been removed", FailureCode::Unavailable),
    ("no longer available", FailureCode::Unavailable),
    ("is not available", FailureCode::Unavailable),
    ("does not exist", FailureCode::Unavailable),
    ("http error 404", FailureCode::Unavailable),
    ("http error 410", FailureCode::Unavailable),
    ("unable to download", FailureCode::Network),
    ("timed out", FailureCode::Network),
    ("connection reset", FailureCode::Network),
    ("connection refused", FailureCode::Network),
    ("name resolution", FailureCode::Network),
    ("getaddrinfo", FailureCode::Network),
    ("network is unreachable", FailureCode::Network),
    ("http error 5", FailureCode::Network),
    ("http error 429", FailureCode::Network),
    ("ssl", FailureCode::Network),
    ("giving up after", FailureCode::Network),
];

/// Code for the engine's last error line; `engine_error` when unknown.
pub fn failure_code(error_text: &str) -> FailureCode {
    let lower = error_text.to_lowercase();
    PHRASES
        .iter()
        .find(|(phrase, _)| lower.contains(phrase))
        .map_or(FailureCode::EngineError, |(_, code)| *code)
}

/// The engine's message without the `ERROR: [site] id:` prefix.
pub fn short_message(error_line: &str) -> &str {
    let text = error_line.trim();
    let text = text.strip_prefix("ERROR:").map_or(text, str::trim_start);
    let Some(rest) = text.strip_prefix('[') else {
        return text;
    };
    // `[site] id: message` → `message`
    rest.split_once("] ")
        .map(|(_, after)| after.split_once(": ").map_or(after, |(_, message)| message))
        .unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::{failure_code, short_message};
    use crate::media::FailureCode;

    #[test]
    fn real_messages_map_to_their_codes() {
        let cases = [
            (
                "ERROR: [youtube] xx: Private video. Sign in if you've been granted access to this video",
                FailureCode::Private,
            ),
            (
                "ERROR: [youtube] xx: Sign in to confirm your age. This video may be inappropriate for some users.",
                FailureCode::LoginRequired,
            ),
            (
                "ERROR: [youtube] xx: Video unavailable. The uploader has not made this video available in your country",
                FailureCode::GeoBlocked,
            ),
            (
                "ERROR: [youtube] xx: Video unavailable. This video has been removed by the uploader",
                FailureCode::Unavailable,
            ),
            (
                "ERROR: Unsupported URL: https://example.com/",
                FailureCode::UnsupportedUrl,
            ),
            (
                "ERROR: [youtube] xx: This video is DRM protected",
                FailureCode::DrmProtected,
            ),
            (
                "ERROR: [youtube] xx: Unable to download webpage: <urlopen error [Errno 8] nodename nor servname provided>",
                FailureCode::Network,
            ),
            (
                "ERROR: unable to write data: [Errno 28] No space left on device",
                FailureCode::DiskFull,
            ),
            (
                "ERROR: [youtube] xx: Premieres in 3 hours",
                FailureCode::Unavailable,
            ),
            ("ERROR: something new", FailureCode::EngineError),
        ];
        for (line, code) in cases {
            assert_eq!(failure_code(line), code, "{line}");
        }
    }

    #[test]
    fn short_message_drops_the_prefix() {
        assert_eq!(
            short_message("ERROR: [youtube] aQ7f: Private video. Sign in"),
            "Private video. Sign in"
        );
        assert_eq!(
            short_message("ERROR: Unsupported URL: x"),
            "Unsupported URL: x"
        );
        assert_eq!(short_message("plain"), "plain");
    }
}

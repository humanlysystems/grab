//! Source arguments, comma lists and link files (spec §3.1–3.3).
//!
//! Parsing borrows from the caller's text: comma pieces and invalid link
//! lines are `&str` slices of the input, and only valid URLs are allocated
//! (as `url::Url`).

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Re-exported so front-ends do not need their own `url` dependency.
pub use url::Url;

/// What one positional argument names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PositionalSource {
    /// One URL, or several from a comma list.
    Urls(Vec<Url>),
    LinkFile(PathBuf),
    Stdin,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("not a URL or a readable file: {0}")]
pub struct NotASource(pub String);

/// One non-comment line of a link file or stdin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkLine<'a> {
    Url(Url),
    /// Becomes an item that fails with `invalid_source`.
    Invalid {
        line_number: usize,
        text: &'a str,
    },
}

#[derive(Debug, Error)]
#[error("{origin} is not valid UTF-8")]
pub struct NotUtf8 {
    pub origin: String,
}

/// Classifies one positional argument (§3.1).
pub fn classify_positional(argument: &str) -> Result<PositionalSource, NotASource> {
    if argument == "-" {
        return Ok(PositionalSource::Stdin);
    }
    if starts_with_http_scheme(argument.trim()) {
        let urls = split_comma_list(argument)
            .into_iter()
            .map(|piece| parse_http_url(piece).ok_or_else(|| NotASource(argument.to_owned())))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(PositionalSource::Urls(urls));
    }
    let path = Path::new(argument);
    if path.is_file() {
        Ok(PositionalSource::LinkFile(path.to_path_buf()))
    } else {
        Err(NotASource(argument.to_owned()))
    }
}

/// Splits a positional argument on commas only when every piece is an
/// http(s) URL and there are at least two pieces (§3.2). Otherwise the
/// whole trimmed argument is one piece.
pub fn split_comma_list(argument: &str) -> Vec<&str> {
    let pieces: Vec<&str> = argument
        .split(',')
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .collect();
    if pieces.len() >= 2 && pieces.iter().all(|piece| starts_with_http_scheme(piece)) {
        pieces
    } else {
        vec![argument.trim()]
    }
}

/// An absolute http or https URL with a non-empty host.
pub fn parse_http_url(text: &str) -> Option<Url> {
    let url = Url::parse(text).ok()?;
    let has_http_scheme = matches!(url.scheme(), "http" | "https");
    let has_host = url.host_str().is_some_and(|host| !host.is_empty());
    (has_http_scheme && has_host).then_some(url)
}

/// Decodes link-file or stdin bytes without copying them: `String::from_utf8`
/// takes ownership of the buffer and only validates it.
pub fn decode_link_bytes(bytes: Vec<u8>, origin: &str) -> Result<String, NotUtf8> {
    String::from_utf8(bytes).map_err(|_| NotUtf8 {
        origin: origin.to_owned(),
    })
}

/// Iterates the meaningful lines of link-file text (§3.3). Lines are never
/// comma-split, which is the escape hatch for URLs that contain `,http`.
pub fn parse_link_text(text: &str) -> impl Iterator<Item = LinkLine<'_>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines().enumerate().filter_map(|(index, raw_line)| {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        Some(match parse_http_url(line) {
            Some(url) => LinkLine::Url(url),
            None => LinkLine::Invalid {
                line_number: index + 1,
                text: line,
            },
        })
    })
}

fn starts_with_http_scheme(text: &str) -> bool {
    let has_prefix = |prefix: &str| {
        text.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    has_prefix("http://") || has_prefix("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dash_is_stdin() {
        assert_eq!(classify_positional("-"), Ok(PositionalSource::Stdin));
    }

    #[test]
    fn single_url() {
        let PositionalSource::Urls(urls) = classify_positional("https://youtu.be/aQ7f").unwrap()
        else {
            panic!("expected URLs");
        };
        assert_eq!(urls.len(), 1);
        assert_eq!(urls[0].host_str(), Some("youtu.be"));
    }

    #[test]
    fn comma_list_splits_only_when_every_piece_is_a_url() {
        assert_eq!(
            split_comma_list("https://a.example/1, https://b.example/2,"),
            ["https://a.example/1", "https://b.example/2"]
        );
        assert_eq!(
            split_comma_list("https://a.example/watch?v=1,2"),
            ["https://a.example/watch?v=1,2"]
        );
        assert_eq!(
            split_comma_list(" https://a.example/1 "),
            ["https://a.example/1"]
        );
    }

    #[test]
    fn scheme_check_is_case_insensitive() {
        assert!(matches!(
            classify_positional("HTTPS://a.example/x"),
            Ok(PositionalSource::Urls(_))
        ));
    }

    #[test]
    fn rejects_non_url_non_file() {
        let error = classify_positional("not-a-thing").unwrap_err();
        assert_eq!(
            error.to_string(),
            "not a URL or a readable file: not-a-thing"
        );
        assert!(classify_positional("http://").is_err());
    }

    #[test]
    fn existing_file_is_a_link_file() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let argument = file.path().to_str().unwrap();
        assert_eq!(
            classify_positional(argument),
            Ok(PositionalSource::LinkFile(file.path().to_path_buf()))
        );
    }

    #[test]
    fn link_text_skips_comments_and_reports_invalid_lines() {
        let text = "\u{feff}# saved links\n\nhttps://a.example/1\n  not a url  \nhttps://a.example/x,https://b.example/y\n";
        let lines: Vec<LinkLine<'_>> = parse_link_text(text).collect();
        assert_eq!(lines.len(), 3);
        assert!(matches!(&lines[0], LinkLine::Url(url) if url.as_str() == "https://a.example/1"));
        assert_eq!(
            lines[1],
            LinkLine::Invalid {
                line_number: 4,
                text: "not a url"
            }
        );
        // Not comma-split: the whole line is one URL.
        assert!(matches!(&lines[2], LinkLine::Url(url) if url.path() == "/x,https://b.example/y"));
    }

    #[test]
    fn decode_rejects_invalid_utf8() {
        assert_eq!(
            decode_link_bytes(b"ok".to_vec(), "links.txt").unwrap(),
            "ok"
        );
        let error = decode_link_bytes(vec![0xff, 0xfe], "links.txt").unwrap_err();
        assert_eq!(error.to_string(), "links.txt is not valid UTF-8");
    }
}

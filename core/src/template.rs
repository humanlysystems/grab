//! Name templates: parsing (spec §5.3) and rendering (spec §5.4).
//!
//! A template is parsed once into segments. Literal text is stored as byte
//! ranges into the original template string, so rendering a path copies each
//! piece of text exactly once, into one output buffer per component.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::PathBuf;
use std::str::FromStr;

use thiserror::Error;

use crate::format::Format;

pub const DEFAULT_SINGLE_TEMPLATE: &str = "{uploader} – {title} [{id}].{ext}";
pub const DEFAULT_COLLECTION_TEMPLATE: &str = "{playlist}/{index} – {title}.{ext}";

/// Longest path component in UTF-8 bytes, including extension and any
/// collision suffix.
const MAX_COMPONENT_BYTES: usize = 200;
const ELLIPSIS: char = '…';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Title,
    Uploader,
    Id,
    Platform,
    Date,
    Playlist,
    Index,
    Quality,
    Ext,
}

impl Token {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "title" => Self::Title,
            "uploader" => Self::Uploader,
            "id" => Self::Id,
            "platform" => Self::Platform,
            "date" => Self::Date,
            "playlist" => Self::Playlist,
            "index" => Self::Index,
            "quality" => Self::Quality,
            "ext" => Self::Ext,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    /// Byte range into `Template::source`.
    Literal(Range<usize>),
    /// Text added by the parser itself (the appended `.` before `{ext}`).
    Static(&'static str),
    Token(Token),
    Separator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    source: Box<str>,
    /// Invariant: the last segment is `Token(Ext)` and the one before it ends
    /// with `.`; `render` relies on this to split stem from extension.
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TemplateError {
    #[error("unknown token {{{0}}} in name template")]
    UnknownToken(String),
    #[error("unmatched '{{' in name template")]
    UnclosedBrace,
    #[error("unmatched '}}' in name template; write '}}}}' for a literal brace")]
    UnmatchedCloseBrace,
    #[error("name template must be a relative path")]
    NotRelative,
    #[error("name template may not contain a '.' or '..' path component")]
    DotComponent,
}

/// Rendered file name is empty apart from its extension (failure code
/// `invalid_name`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("rendered file name is empty")]
pub struct InvalidName;

/// Position of an item in a collection, both 1-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectionPosition {
    pub index: u32,
    pub count: u32,
}

/// Values for one item. All text is borrowed from the item's metadata.
#[derive(Debug, Clone, Copy)]
pub struct TemplateValues<'a> {
    pub title: &'a str,
    pub uploader: Option<&'a str>,
    pub id: &'a str,
    pub platform: &'a str,
    pub upload_date: Option<&'a str>,
    pub collection_title: Option<&'a str>,
    pub collection_position: Option<CollectionPosition>,
    /// `1080p`-style for mp4, `320k`-style for mp3.
    pub quality_label: &'a str,
    pub format: Format,
}

/// A rendered, sanitised relative path whose final file name can still take
/// a collision suffix (§5.5) without re-rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedName {
    directories: Vec<String>,
    stem: String,
    extension: &'static str,
}

impl Template {
    pub fn parse(source: &str) -> Result<Self, TemplateError> {
        reject_absolute(source)?;
        let mut segments = tokenize(source)?;
        reject_dot_components(source, &segments)?;
        if !ends_with_dot_ext(source, &segments) {
            segments.push(Segment::Static("."));
            segments.push(Segment::Token(Token::Ext));
        }
        Ok(Self {
            source: source.into(),
            segments,
        })
    }

    pub fn default_single() -> Self {
        Self::parse(DEFAULT_SINGLE_TEMPLATE).expect("default single template is valid")
    }

    pub fn default_collection() -> Self {
        Self::parse(DEFAULT_COLLECTION_TEMPLATE).expect("default collection template is valid")
    }

    pub fn as_str(&self) -> &str {
        &self.source
    }

    pub fn render(&self, values: &TemplateValues<'_>) -> Result<RenderedName, InvalidName> {
        let groups: Vec<&[Segment]> = self.segments.split(|s| *s == Segment::Separator).collect();
        let (file_group, directory_groups) = groups
            .split_last()
            .expect("split always yields at least one group");

        let mut directories = Vec::with_capacity(directory_groups.len());
        for group in directory_groups {
            let raw = self.render_group(group, values);
            let clean = sanitize_component(&raw);
            if !clean.is_empty() {
                directories.push(fit_component(&protect_reserved_name(&clean), ""));
            }
        }

        // Drop the trailing `{ext}` token, render the rest, then drop the dot.
        let stem_segments = &file_group[..file_group.len() - 1];
        let raw_stem = self.render_group(stem_segments, values);
        let raw_stem = raw_stem.strip_suffix('.').unwrap_or(&raw_stem);
        let clean_stem = sanitize_component(raw_stem);
        if clean_stem.is_empty() {
            return Err(InvalidName);
        }
        Ok(RenderedName {
            directories,
            stem: protect_reserved_name(&clean_stem).into_owned(),
            extension: values.format.extension(),
        })
    }

    fn render_group(&self, group: &[Segment], values: &TemplateValues<'_>) -> String {
        let mut rendered = String::with_capacity(64);
        for segment in group {
            match segment {
                Segment::Literal(range) => rendered.push_str(&self.source[range.clone()]),
                Segment::Static(text) => rendered.push_str(text),
                Segment::Token(token) => push_token_value(&mut rendered, *token, values),
                Segment::Separator => unreachable!("groups are split on separators"),
            }
        }
        rendered
    }
}

impl FromStr for Template {
    type Err = TemplateError;

    fn from_str(source: &str) -> Result<Self, Self::Err> {
        Self::parse(source)
    }
}

impl RenderedName {
    pub fn directories(&self) -> &[String] {
        &self.directories
    }

    /// File name with an optional collision number: `stem (2).mp4`.
    /// The 200-byte limit is applied after the suffix is added.
    pub fn file_name(&self, collision: Option<u32>) -> String {
        let tail = match collision {
            Some(number) => format!(" ({number}).{}", self.extension),
            None => format!(".{}", self.extension),
        };
        fit_component(&self.stem, &tail)
    }

    pub fn relative_path(&self, collision: Option<u32>) -> PathBuf {
        let mut path: PathBuf = self.directories.iter().collect();
        path.push(self.file_name(collision));
        path
    }
}

fn reject_absolute(source: &str) -> Result<(), TemplateError> {
    let bytes = source.as_bytes();
    let is_rooted = matches!(bytes.first(), Some(b'/' | b'\\'));
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if is_rooted || has_drive_prefix {
        Err(TemplateError::NotRelative)
    } else {
        Ok(())
    }
}

fn tokenize(source: &str) -> Result<Vec<Segment>, TemplateError> {
    let bytes = source.as_bytes();
    let mut segments = Vec::new();
    let mut literal_start = 0;
    let mut index = 0;
    // Braces and separators are ASCII, so every index used for slicing is a
    // char boundary even when the template contains multi-byte text.
    while index < bytes.len() {
        match bytes[index] {
            b'{' if bytes.get(index + 1) == Some(&b'{') => {
                push_literal(&mut segments, literal_start..index + 1);
                index += 2;
                literal_start = index;
            }
            b'{' => {
                push_literal(&mut segments, literal_start..index);
                let name_start = index + 1;
                let name_length = source[name_start..]
                    .find('}')
                    .ok_or(TemplateError::UnclosedBrace)?;
                let name = &source[name_start..name_start + name_length];
                let token = Token::from_name(name)
                    .ok_or_else(|| TemplateError::UnknownToken(name.to_owned()))?;
                segments.push(Segment::Token(token));
                index = name_start + name_length + 1;
                literal_start = index;
            }
            b'}' if bytes.get(index + 1) == Some(&b'}') => {
                push_literal(&mut segments, literal_start..index + 1);
                index += 2;
                literal_start = index;
            }
            b'}' => return Err(TemplateError::UnmatchedCloseBrace),
            b'/' | b'\\' => {
                push_literal(&mut segments, literal_start..index);
                segments.push(Segment::Separator);
                index += 1;
                literal_start = index;
            }
            _ => index += 1,
        }
    }
    push_literal(&mut segments, literal_start..bytes.len());
    Ok(segments)
}

fn push_literal(segments: &mut Vec<Segment>, range: Range<usize>) {
    if !range.is_empty() {
        segments.push(Segment::Literal(range));
    }
}

fn reject_dot_components(source: &str, segments: &[Segment]) -> Result<(), TemplateError> {
    for component in segments.split(|s| *s == Segment::Separator) {
        if let [Segment::Literal(range)] = component {
            let text = &source[range.clone()];
            if text == "." || text == ".." {
                return Err(TemplateError::DotComponent);
            }
        }
    }
    Ok(())
}

fn ends_with_dot_ext(source: &str, segments: &[Segment]) -> bool {
    match segments {
        [.., Segment::Literal(range), Segment::Token(Token::Ext)] => {
            source[range.clone()].ends_with('.')
        }
        _ => false,
    }
}

fn push_token_value(rendered: &mut String, token: Token, values: &TemplateValues<'_>) {
    match token {
        Token::Title => rendered.push_str(values.title),
        Token::Uploader => rendered.push_str(values.uploader.unwrap_or("unknown")),
        Token::Id => rendered.push_str(values.id),
        Token::Platform => rendered.push_str(values.platform),
        Token::Date => rendered.push_str(values.upload_date.unwrap_or("unknown-date")),
        Token::Playlist => rendered.push_str(values.collection_title.unwrap_or("")),
        Token::Index => {
            if let Some(position) = values.collection_position {
                let width = decimal_digit_count(position.count);
                write!(rendered, "{:0width$}", position.index)
                    .expect("writing to a String cannot fail");
            }
        }
        Token::Quality => rendered.push_str(values.quality_label),
        Token::Ext => rendered.push_str(values.format.extension()),
    }
}

fn decimal_digit_count(value: u32) -> usize {
    value.max(1).ilog10() as usize + 1
}

fn is_forbidden_in_component(character: char) -> bool {
    matches!(
        character,
        '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
    ) || character.is_control()
}

/// Spec §5.4 step 2. Borrows when nothing needs replacing, which is the
/// common case for ordinary titles.
fn sanitize_component(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim_matches(|character: char| character == ' ' || character == '.');
    if !trimmed.contains(is_forbidden_in_component) {
        return Cow::Borrowed(trimmed);
    }
    // '_' is neither a space nor a dot, so replacing cannot create new
    // leading or trailing characters that would need trimming.
    Cow::Owned(
        trimmed
            .chars()
            .map(|character| {
                if is_forbidden_in_component(character) {
                    '_'
                } else {
                    character
                }
            })
            .collect(),
    )
}

/// Spec §5.4 step 3: Windows device names are prefixed with `_` on every OS.
fn protect_reserved_name(component: &str) -> Cow<'_, str> {
    let base_name = component.split('.').next().unwrap_or(component);
    if is_windows_device_name(base_name) {
        Cow::Owned(format!("_{component}"))
    } else {
        Cow::Borrowed(component)
    }
}

fn is_windows_device_name(base_name: &str) -> bool {
    const FIXED_NAMES: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];
    if FIXED_NAMES
        .iter()
        .any(|name| base_name.eq_ignore_ascii_case(name))
    {
        return true;
    }
    let bytes = base_name.as_bytes();
    bytes.len() == 4
        && (bytes[..3].eq_ignore_ascii_case(b"COM") || bytes[..3].eq_ignore_ascii_case(b"LPT"))
        && (b'1'..=b'9').contains(&bytes[3])
}

/// Joins `stem` and `tail`, shortening `stem` at a char boundary and adding
/// `…` when the result would exceed `MAX_COMPONENT_BYTES`.
fn fit_component(stem: &str, tail: &str) -> String {
    if stem.len() + tail.len() <= MAX_COMPONENT_BYTES {
        let mut component = String::with_capacity(stem.len() + tail.len());
        component.push_str(stem);
        component.push_str(tail);
        return component;
    }
    let budget = MAX_COMPONENT_BYTES - tail.len() - ELLIPSIS.len_utf8();
    let mut cut = budget.min(stem.len());
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut component = String::with_capacity(MAX_COMPONENT_BYTES);
    component.push_str(&stem[..cut]);
    component.push(ELLIPSIS);
    component.push_str(tail);
    component
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn single_values(title: &str) -> TemplateValues<'_> {
        TemplateValues {
            title,
            uploader: Some("Slow Streets"),
            id: "aQ7f",
            platform: "YouTube",
            upload_date: Some("2026-12-03"),
            collection_title: None,
            collection_position: None,
            quality_label: "1080p",
            format: Format::Mp4,
        }
    }

    #[test]
    fn default_single_template() {
        let name = Template::default_single()
            .render(&single_values("Night Drive"))
            .unwrap();
        assert_eq!(
            name.relative_path(None),
            Path::new("Slow Streets – Night Drive [aQ7f].mp4")
        );
    }

    #[test]
    fn default_collection_template_pads_index() {
        let values = TemplateValues {
            collection_title: Some("lofi beats"),
            collection_position: Some(CollectionPosition {
                index: 7,
                count: 24,
            }),
            format: Format::Mp3,
            quality_label: "320k",
            ..single_values("midnight library")
        };
        let name = Template::default_collection().render(&values).unwrap();
        assert_eq!(
            name.relative_path(None),
            Path::new("lofi beats/07 – midnight library.mp3")
        );
    }

    #[test]
    fn collection_folder_disappears_for_single_items() {
        let name = Template::default_collection()
            .render(&single_values("Clip"))
            .unwrap();
        assert!(name.directories().is_empty());
        assert_eq!(name.file_name(None), "– Clip.mp4");
    }

    #[test]
    fn ext_is_appended_when_missing() {
        let template = Template::parse("{index} {title}").unwrap();
        let name = template.render(&single_values("Clip")).unwrap();
        assert_eq!(name.file_name(None), "Clip.mp4");
    }

    #[test]
    fn literal_braces() {
        let template = Template::parse("{{{title}}}").unwrap();
        assert_eq!(
            template
                .render(&single_values("x"))
                .unwrap()
                .file_name(None),
            "{x}.mp4"
        );
    }

    #[test]
    fn syntax_errors() {
        assert_eq!(
            Template::parse("{nope}"),
            Err(TemplateError::UnknownToken("nope".into()))
        );
        assert_eq!(Template::parse("{title"), Err(TemplateError::UnclosedBrace));
        assert_eq!(
            Template::parse("title}"),
            Err(TemplateError::UnmatchedCloseBrace)
        );
        for absolute in ["/x/{title}", "\\x", "//server/x", "C:{title}"] {
            assert_eq!(Template::parse(absolute), Err(TemplateError::NotRelative));
        }
        for dotted in ["./{title}", "a/../{title}", "a\\..\\b"] {
            assert_eq!(Template::parse(dotted), Err(TemplateError::DotComponent));
        }
        assert!(Template::parse("ep..final {title}").is_ok());
    }

    #[test]
    fn token_values_are_sanitised() {
        let name = Template::parse("{title}")
            .unwrap()
            .render(&single_values(" AC/DC: Live? \u{7} ."))
            .unwrap();
        assert_eq!(name.file_name(None), "AC_DC_ Live_ _.mp4");
    }

    #[test]
    fn sanitize_borrows_clean_text() {
        assert!(matches!(
            sanitize_component("plain title"),
            Cow::Borrowed("plain title")
        ));
    }

    #[test]
    fn windows_device_names_are_prefixed() {
        let name = Template::parse("{title}")
            .unwrap()
            .render(&single_values("con"))
            .unwrap();
        assert_eq!(name.file_name(None), "_con.mp4");
        let name = Template::parse("{title}")
            .unwrap()
            .render(&single_values("COM3.backup"))
            .unwrap();
        assert_eq!(name.file_name(None), "_COM3.backup.mp4");
        let name = Template::parse("{title}")
            .unwrap()
            .render(&single_values("COM10"))
            .unwrap();
        assert_eq!(name.file_name(None), "COM10.mp4");
    }

    #[test]
    fn empty_file_name_is_an_error() {
        let template = Template::parse("{playlist}").unwrap();
        assert_eq!(template.render(&single_values("x")), Err(InvalidName));
    }

    #[test]
    fn long_names_are_shortened_with_suffix_counted() {
        let long_title = "é".repeat(150); // 300 bytes
        let name = Template::parse("{title}")
            .unwrap()
            .render(&single_values(&long_title))
            .unwrap();
        let plain = name.file_name(None);
        let suffixed = name.file_name(Some(12));
        assert!(plain.len() <= 200 && suffixed.len() <= 200);
        assert!(plain.ends_with("….mp4"));
        assert!(suffixed.ends_with("… (12).mp4"));
    }

    #[test]
    fn collision_suffix() {
        let name = Template::default_single()
            .render(&single_values("Clip"))
            .unwrap();
        assert_eq!(
            name.file_name(Some(2)),
            "Slow Streets – Clip [aQ7f] (2).mp4"
        );
    }
}

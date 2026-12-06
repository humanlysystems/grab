//! Subtitle language lists (spec §6.2).

use std::str::FromStr;

use crate::error::InvalidValue;

const EXPECTED: &str = "expected comma-separated language tags like en or pt-BR";

/// Canonical, de-duplicated language tags in request order.
/// Canonical form: lower-case language, upper-case region (`pt-BR`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubtitleLanguages(Vec<String>);

impl SubtitleLanguages {
    pub fn none() -> Self {
        Self(Vec::new())
    }

    /// What bare `--subs` means.
    pub fn english() -> Self {
        Self(vec!["en".to_owned()])
    }

    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Builds a list from separate tags; `original` is quoted in the error.
    pub fn from_tags<'a>(
        tags: impl IntoIterator<Item = &'a str>,
        original: &str,
    ) -> Result<Self, InvalidValue> {
        let mut canonical_tags: Vec<String> = Vec::new();
        for tag in tags {
            let canonical = canonical_tag(tag)
                .ok_or_else(|| InvalidValue::new("subtitle languages", original, EXPECTED))?;
            if !canonical_tags.contains(&canonical) {
                canonical_tags.push(canonical);
            }
        }
        Ok(Self(canonical_tags))
    }
}

impl FromStr for SubtitleLanguages {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::from_tags(text.split(',').map(str::trim), text)
    }
}

/// `ll` or `ll-RR`, letters only.
fn canonical_tag(tag: &str) -> Option<String> {
    let (language, region) = match tag.split_once('-') {
        Some((language, region)) => (language, Some(region)),
        None => (tag, None),
    };
    let is_two_letters =
        |part: &str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_alphabetic());
    if !is_two_letters(language) || region.is_some_and(|region| !is_two_letters(region)) {
        return None;
    }
    let mut canonical = String::with_capacity(5);
    canonical.extend(language.chars().map(|c| c.to_ascii_lowercase()));
    if let Some(region) = region {
        canonical.push('-');
        canonical.extend(region.chars().map(|c| c.to_ascii_uppercase()));
    }
    Some(canonical)
}

#[cfg(test)]
mod tests {
    use super::SubtitleLanguages;

    #[test]
    fn canonicalises_and_deduplicates_in_order() {
        let languages: SubtitleLanguages = "EN, pt-br,en,de".parse().unwrap();
        assert_eq!(languages.as_slice(), ["en", "pt-BR", "de"]);
    }

    #[test]
    fn rejects_bad_tags() {
        for text in ["", "e", "eng", "en-", "en-USA", "e1", "en,,de", "zh-Hans"] {
            assert!(
                text.parse::<SubtitleLanguages>().is_err(),
                "accepted {text:?}"
            );
        }
    }

    #[test]
    fn english_and_none() {
        assert_eq!(SubtitleLanguages::english().as_slice(), ["en"]);
        assert!(SubtitleLanguages::none().is_empty());
    }
}

//! Choices made in the Grab panel, turned into the same overrides the CLI
//! builds from its flags, with the same validators.

use std::path::PathBuf;

use grabbr::config::FileConfig;
use grabbr::format::Format;
use grabbr::settings::CliOverrides;
use grabbr::trim::TrimSpec;
use serde::Deserialize;

/// Every field is optional: absent means the config file or default applies.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GrabOptions {
    pub format: Option<String>,
    pub quality: Option<String>,
    pub bitrate: Option<String>,
    /// `start-end` as in `--trim`.
    pub trim: Option<String>,
    /// Subtitle language tags; empty turns subtitles off.
    pub subs: Option<Vec<String>>,
    pub thumbnail: Option<bool>,
    pub tags: Option<bool>,
    pub normalize: Option<bool>,
    pub skip_existing: Option<bool>,
    pub name: Option<String>,
    pub download_to: Option<String>,
}

/// Overrides for one run, or the first invalid value.
pub struct RunChoices {
    pub overrides: CliOverrides,
    pub trim: Option<TrimSpec>,
    pub format: Format,
}

impl GrabOptions {
    /// Values that do not apply to the effective format are dropped rather
    /// than refused: the panel keeps both rows' choices while the user
    /// switches between MP4 and MP3.
    pub fn choices(&self, file: &FileConfig) -> Result<RunChoices, String> {
        let format = match &self.format {
            Some(text) => Some(parse::<Format>(text)?),
            None => None,
        };
        let effective = format.or(file.format).unwrap_or(Format::DEFAULT);
        let is_mp4 = effective == Format::Mp4;
        let overrides = CliOverrides {
            format,
            quality: parse_if(is_mp4, self.quality.as_deref())?,
            bitrate: parse_if(!is_mp4, self.bitrate.as_deref())?,
            download_to: self.download_to.as_ref().map(PathBuf::from),
            name: parse_if(true, self.name.as_deref())?,
            thumbnail: self.thumbnail,
            tags: self.tags,
            normalize: self.normalize.filter(|_| !is_mp4),
            subs: match (&self.subs, is_mp4) {
                (Some(tags), true) => Some(
                    grabbr::subs::SubtitleLanguages::from_tags(
                        tags.iter().map(String::as_str),
                        &tags.join(","),
                    )
                    .map_err(|error| error.to_string())?,
                ),
                _ => None,
            },
            skip_existing: self.skip_existing,
            ..CliOverrides::default()
        };
        Ok(RunChoices {
            overrides,
            trim: parse_if(true, self.trim.as_deref())?,
            format: effective,
        })
    }
}

fn parse<T: std::str::FromStr>(text: &str) -> Result<T, String>
where
    T::Err: std::fmt::Display,
{
    text.parse().map_err(|error: T::Err| error.to_string())
}

fn parse_if<T: std::str::FromStr>(applies: bool, text: Option<&str>) -> Result<Option<T>, String>
where
    T::Err: std::fmt::Display,
{
    match text {
        Some(text) if applies => parse(text).map(Some),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_for_the_other_format_are_dropped() {
        let options = GrabOptions {
            format: Some("mp3".into()),
            quality: Some("720".into()),
            bitrate: Some("192".into()),
            normalize: Some(true),
            subs: Some(vec!["en".into()]),
            ..GrabOptions::default()
        };
        let choices = options.choices(&FileConfig::default()).unwrap();
        assert_eq!(choices.format, Format::Mp3);
        assert!(choices.overrides.quality.is_none());
        assert!(choices.overrides.subs.is_none());
        assert_eq!(
            choices.overrides.bitrate.map(|bitrate| bitrate.kbps()),
            Some(192)
        );
        assert_eq!(choices.overrides.normalize, Some(true));
    }

    #[test]
    fn invalid_values_are_reported_with_the_cli_message() {
        let options = GrabOptions {
            trim: Some("9-3".into()),
            ..GrabOptions::default()
        };
        let error = options.choices(&FileConfig::default()).err().unwrap();
        assert!(error.contains("trim"), "{error}");
    }

    #[test]
    fn format_from_the_config_file_decides_what_applies() {
        let file = FileConfig {
            format: Some(Format::Mp3),
            ..FileConfig::default()
        };
        let options = GrabOptions {
            quality: Some("720".into()),
            ..GrabOptions::default()
        };
        assert!(options.choices(&file).unwrap().overrides.quality.is_none());
    }
}

//! Effective settings: command line > config file > built-in default
//! (spec §10.2), plus the format combination rules (spec §13).

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::config::FileConfig;
use crate::format::{AudioBitrate, Format, VideoQuality};
use crate::locations::Locations;
use crate::run_control::{Jobs, RateLimit, Retries};
use crate::subs::SubtitleLanguages;
use crate::template::Template;

/// Values given on the command line. `None` means "not given", which is how
/// the combination rules tell command-line options from config values.
#[derive(Debug, Clone, Default)]
pub struct CliOverrides {
    pub format: Option<Format>,
    pub quality: Option<VideoQuality>,
    pub bitrate: Option<AudioBitrate>,
    pub download_to: Option<PathBuf>,
    pub platform_dirs: Option<bool>,
    pub name: Option<Template>,
    pub thumbnail: Option<bool>,
    pub tags: Option<bool>,
    pub normalize: Option<bool>,
    /// `Some(empty)` is `--no-subs`.
    pub subs: Option<SubtitleLanguages>,
    pub skip_existing: Option<bool>,
    pub overwrite: Option<bool>,
    pub jobs: Option<Jobs>,
    pub limit_rate: Option<RateLimit>,
    pub retries: Option<Retries>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub format: Format,
    pub quality: VideoQuality,
    pub bitrate: AudioBitrate,
    pub video_dir: PathBuf,
    pub audio_dir: PathBuf,
    pub platform_dirs: bool,
    pub single_name: Template,
    pub collection_name: Template,
    pub thumbnail: bool,
    pub tags: bool,
    pub normalize: bool,
    pub subs: SubtitleLanguages,
    pub skip_existing: bool,
    pub overwrite: bool,
    pub jobs: Jobs,
    pub limit_rate: RateLimit,
    pub retries: Retries,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CombinationError {
    #[error("--quality applies to mp4; use --bitrate for mp3")]
    QualityWithMp3,
    #[error("--subs applies to mp4 only")]
    SubsWithMp3,
    #[error("--bitrate applies to mp3; use --quality for mp4")]
    BitrateWithMp4,
    #[error("--normalize applies to mp3 only")]
    NormalizeWithMp4,
}

impl Settings {
    /// Checks the combination rules against the effective format, then
    /// merges the three layers.
    pub fn resolve(
        cli: CliOverrides,
        file: FileConfig,
        locations: &Locations,
    ) -> Result<Self, CombinationError> {
        let format = cli.format.or(file.format).unwrap_or(Format::DEFAULT);
        check_format_combinations(&cli, format)?;
        Ok(Self {
            format,
            quality: cli
                .quality
                .or(file.quality)
                .unwrap_or(VideoQuality::DEFAULT),
            bitrate: cli
                .bitrate
                .or(file.bitrate)
                .unwrap_or(AudioBitrate::DEFAULT),
            video_dir: cli
                .download_to
                .clone()
                .or(file.video_dir)
                .unwrap_or_else(|| locations.default_video_dir.clone()),
            audio_dir: cli
                .download_to
                .or(file.audio_dir)
                .unwrap_or_else(|| locations.default_audio_dir.clone()),
            platform_dirs: cli.platform_dirs.or(file.platform_dirs).unwrap_or(true),
            single_name: cli
                .name
                .clone()
                .or(file.single_name)
                .unwrap_or_else(Template::default_single),
            collection_name: cli
                .name
                .or(file.collection_name)
                .unwrap_or_else(Template::default_collection),
            thumbnail: cli.thumbnail.or(file.thumbnail).unwrap_or(true),
            tags: cli.tags.or(file.tags).unwrap_or(true),
            normalize: cli.normalize.or(file.normalize).unwrap_or(false),
            subs: cli.subs.or(file.subs).unwrap_or_default(),
            skip_existing: cli.skip_existing.or(file.skip_existing).unwrap_or(true),
            overwrite: cli.overwrite.or(file.overwrite).unwrap_or(false),
            jobs: cli.jobs.or(file.jobs).unwrap_or(Jobs::DEFAULT),
            limit_rate: cli
                .limit_rate
                .or(file.limit_rate)
                .unwrap_or(RateLimit::UNLIMITED),
            retries: cli.retries.or(file.retries).unwrap_or(Retries::DEFAULT),
        })
    }

    /// Download directory for the effective format.
    pub fn output_dir(&self) -> &Path {
        match self.format {
            Format::Mp4 => &self.video_dir,
            Format::Mp3 => &self.audio_dir,
        }
    }
}

/// Only options given on the command line are checked. Format-specific
/// config values that do not apply are ignored, not errors (spec §10.3).
/// Negative switches (`--no-normalize`, `--no-subs`) never conflict.
fn check_format_combinations(cli: &CliOverrides, format: Format) -> Result<(), CombinationError> {
    match format {
        Format::Mp3 if cli.quality.is_some() => Err(CombinationError::QualityWithMp3),
        Format::Mp3 if cli.subs.as_ref().is_some_and(|subs| !subs.is_empty()) => {
            Err(CombinationError::SubsWithMp3)
        }
        Format::Mp4 if cli.bitrate.is_some() => Err(CombinationError::BitrateWithMp4),
        Format::Mp4 if cli.normalize == Some(true) => Err(CombinationError::NormalizeWithMp4),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locations() -> Locations {
        crate::locations::xdg_locations(PathBuf::from("/home/ana"), |_| None)
    }

    #[test]
    fn defaults_when_nothing_is_set() {
        let settings =
            Settings::resolve(CliOverrides::default(), FileConfig::default(), &locations())
                .unwrap();
        assert_eq!(settings.format, Format::Mp4);
        assert_eq!(settings.quality, VideoQuality::DEFAULT);
        assert_eq!(settings.output_dir(), Path::new("/home/ana/Videos/grab"));
        assert!(
            settings.platform_dirs && settings.thumbnail && settings.tags && settings.skip_existing
        );
        assert!(!settings.normalize && !settings.overwrite);
        assert_eq!(settings.jobs, Jobs::DEFAULT);
    }

    #[test]
    fn command_line_beats_config_beats_default() {
        let file = FileConfig {
            format: Some(Format::Mp3),
            jobs: Some("5".parse().unwrap()),
            tags: Some(false),
            ..FileConfig::default()
        };
        let cli = CliOverrides {
            jobs: Some("2".parse().unwrap()),
            ..CliOverrides::default()
        };
        let settings = Settings::resolve(cli, file, &locations()).unwrap();
        assert_eq!(settings.format, Format::Mp3);
        assert_eq!(settings.jobs.get(), 2);
        assert!(!settings.tags);
        assert_eq!(settings.output_dir(), Path::new("/home/ana/Music/grab"));
    }

    #[test]
    fn download_to_and_name_apply_to_both_kinds() {
        let cli = CliOverrides {
            download_to: Some(PathBuf::from("/tmp/out")),
            name: Some("{title}".parse().unwrap()),
            ..CliOverrides::default()
        };
        let settings = Settings::resolve(cli, FileConfig::default(), &locations()).unwrap();
        assert_eq!(settings.video_dir, settings.audio_dir);
        assert_eq!(settings.single_name, settings.collection_name);
    }

    #[test]
    fn combination_rules_use_effective_format() {
        let mp3_from_config = FileConfig {
            format: Some(Format::Mp3),
            ..FileConfig::default()
        };
        let quality_on_command_line = CliOverrides {
            quality: Some(VideoQuality::Best),
            ..CliOverrides::default()
        };
        assert_eq!(
            Settings::resolve(quality_on_command_line, mp3_from_config, &locations()),
            Err(CombinationError::QualityWithMp3)
        );
        let bitrate_with_mp4 = CliOverrides {
            bitrate: Some(AudioBitrate::DEFAULT),
            ..CliOverrides::default()
        };
        assert_eq!(
            Settings::resolve(bitrate_with_mp4, FileConfig::default(), &locations()),
            Err(CombinationError::BitrateWithMp4)
        );
    }

    #[test]
    fn config_values_for_the_other_format_are_ignored() {
        let file = FileConfig {
            bitrate: Some(AudioBitrate::DEFAULT),
            normalize: Some(true),
            ..FileConfig::default()
        };
        assert!(Settings::resolve(CliOverrides::default(), file, &locations()).is_ok());
    }

    #[test]
    fn negative_switches_never_conflict() {
        let cli = CliOverrides {
            normalize: Some(false),
            ..CliOverrides::default()
        };
        assert!(Settings::resolve(cli, FileConfig::default(), &locations()).is_ok());
        let cli = CliOverrides {
            format: Some(Format::Mp3),
            subs: Some(SubtitleLanguages::none()),
            ..CliOverrides::default()
        };
        assert!(Settings::resolve(cli, FileConfig::default(), &locations()).is_ok());
    }
}

//! Command-line grammar (spec §2) and flag definitions (spec §4–§11).

use std::path::PathBuf;

use clap::Parser;
use grabbr::format::{AudioBitrate, Format, VideoQuality};
use grabbr::items::ItemRanges;
use grabbr::run_control::{Jobs, RateLimit, Retries};
use grabbr::settings::CliOverrides;
use grabbr::subs::SubtitleLanguages;
use grabbr::template::Template;
use grabbr::trim::TrimSpec;

/// `args_override_self` gives "last one wins" for repeated options
/// (spec §2 rule 6); `overrides_with` gives the same for each on/off pair.
#[derive(Debug, Parser)]
#[command(
    name = "grab",
    about = "Download videos and audio as MP4 or MP3",
    disable_version_flag = true,
    args_override_self = true
)]
pub struct Cli {
    /// URL, comma list of URLs, link file, or - for stdin
    #[arg(value_name = "SOURCE")]
    pub sources: Vec<String>,

    /// Output format
    #[arg(short = 'f', long, value_name = "mp4|mp3", overrides_with = "audio")]
    pub format: Option<Format>,
    /// Same as --format mp3
    #[arg(short = 'x', long = "audio", overrides_with = "format")]
    pub audio: bool,
    /// Video quality (shorter side in pixels) or best
    #[arg(short = 'q', long, value_name = "QUALITY")]
    pub quality: Option<VideoQuality>,
    /// MP3 bitrate in kbps
    #[arg(short = 'b', long, value_name = "KBPS")]
    pub bitrate: Option<AudioBitrate>,

    /// Directory for both formats in this run
    #[arg(short = 'o', long = "download-to", value_name = "DIR")]
    pub download_to: Option<PathBuf>,
    #[arg(long, overrides_with = "no_platform_dirs")]
    pub platform_dirs: bool,
    /// Do not create <Platform>/ subfolders
    #[arg(long, overrides_with = "platform_dirs")]
    pub no_platform_dirs: bool,
    /// File name template
    #[arg(short = 'n', long, value_name = "TEMPLATE")]
    pub name: Option<Template>,
    /// Replace an existing file at the target path
    #[arg(long, overrides_with = "no_overwrite")]
    pub overwrite: bool,
    #[arg(long, overrides_with = "overwrite")]
    pub no_overwrite: bool,

    /// Keep only START-END of a single item
    #[arg(long, value_name = "START-END", allow_hyphen_values = true)]
    pub trim: Option<TrimSpec>,
    /// Embed subtitles; bare --subs means en, --subs=en,pt-BR sets a list
    #[arg(
        long,
        value_name = "LIST",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "en",
        overrides_with = "no_subs"
    )]
    pub subs: Option<SubtitleLanguages>,
    #[arg(long, overrides_with = "subs")]
    pub no_subs: bool,
    #[arg(long, overrides_with = "no_thumbnail")]
    pub thumbnail: bool,
    #[arg(long, overrides_with = "thumbnail")]
    pub no_thumbnail: bool,
    #[arg(long, overrides_with = "no_tags")]
    pub tags: bool,
    #[arg(long, overrides_with = "tags")]
    pub no_tags: bool,
    /// Normalise MP3 loudness to -14 LUFS
    #[arg(long, overrides_with = "no_normalize")]
    pub normalize: bool,
    #[arg(long, overrides_with = "normalize")]
    pub no_normalize: bool,

    /// Playlist positions to download, e.g. 1-5,8,12-
    #[arg(long, value_name = "RANGES")]
    pub items: Option<ItemRanges>,
    #[arg(long, overrides_with = "no_skip_existing")]
    pub skip_existing: bool,
    /// Download even if the library already has the item
    #[arg(long, overrides_with = "skip_existing")]
    pub no_skip_existing: bool,

    /// Parallel downloads (1-8)
    #[arg(short = 'j', long, value_name = "N")]
    pub jobs: Option<Jobs>,
    /// Total speed limit, e.g. 800K or 5M
    #[arg(long, value_name = "RATE")]
    pub limit_rate: Option<RateLimit>,
    /// Network retries (0-10)
    #[arg(long, value_name = "N")]
    pub retries: Option<Retries>,
    /// Show the plan without downloading
    #[arg(long)]
    pub dry_run: bool,
    /// Write JSON events to stdout
    #[arg(long)]
    pub json: bool,
    #[arg(long)]
    pub quiet: bool,
    #[arg(short = 'v', long)]
    pub verbose: bool,
    #[arg(long)]
    pub no_color: bool,

    /// Use a different config file
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Accept the usage terms without a prompt
    #[arg(long)]
    pub accept_terms: bool,
    /// Check the download engine and settings
    #[arg(long)]
    pub doctor: bool,
    /// Update the bundled yt-dlp
    #[arg(long)]
    pub update_engine: bool,
    /// Print version information
    #[arg(short = 'V', long)]
    pub version: bool,
}

impl Cli {
    /// Values for the settings merge. Only options present on the command
    /// line become `Some`, which the combination rules depend on.
    pub fn overrides(&self) -> CliOverrides {
        CliOverrides {
            format: if self.audio {
                Some(Format::Mp3)
            } else {
                self.format
            },
            quality: self.quality,
            bitrate: self.bitrate,
            download_to: self.download_to.clone(),
            platform_dirs: switch_pair(self.platform_dirs, self.no_platform_dirs),
            name: self.name.clone(),
            thumbnail: switch_pair(self.thumbnail, self.no_thumbnail),
            tags: switch_pair(self.tags, self.no_tags),
            normalize: switch_pair(self.normalize, self.no_normalize),
            subs: if self.no_subs {
                Some(SubtitleLanguages::none())
            } else {
                self.subs.clone()
            },
            skip_existing: switch_pair(self.skip_existing, self.no_skip_existing),
            overwrite: switch_pair(self.overwrite, self.no_overwrite),
            jobs: self.jobs,
            limit_rate: self.limit_rate,
            retries: self.retries,
        }
    }

    /// True when any option from spec §4–§8 was given; these cannot be
    /// combined with `--doctor` or `--update-engine`.
    pub fn has_download_options(&self) -> bool {
        let switches = [
            self.audio,
            self.platform_dirs,
            self.no_platform_dirs,
            self.overwrite,
            self.no_overwrite,
            self.no_subs,
            self.thumbnail,
            self.no_thumbnail,
            self.tags,
            self.no_tags,
            self.normalize,
            self.no_normalize,
            self.skip_existing,
            self.no_skip_existing,
            self.dry_run,
            self.json,
            self.quiet,
            self.verbose,
            self.no_color,
        ];
        let values = [
            self.format.is_some(),
            self.quality.is_some(),
            self.bitrate.is_some(),
            self.download_to.is_some(),
            self.name.is_some(),
            self.trim.is_some(),
            self.subs.is_some(),
            self.items.is_some(),
            self.jobs.is_some(),
            self.limit_rate.is_some(),
            self.retries.is_some(),
        ];
        switches.into_iter().chain(values).any(|given| given)
    }
}

/// `overrides_with` leaves at most one of the pair set.
fn switch_pair(on: bool, off: bool) -> Option<bool> {
    match (on, off) {
        (true, _) => Some(true),
        (false, true) => Some(false),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("grab").chain(arguments.iter().copied())).unwrap()
    }

    #[test]
    fn last_occurrence_wins() {
        let cli = parse(&["-q", "720", "-q", "1080", "u"]);
        assert_eq!(cli.quality, Some(VideoQuality::MaxShortSide(1080)));
    }

    #[test]
    fn every_occurrence_is_validated() {
        let arguments = ["grab", "-q", "999", "-q", "1080", "u"];
        assert!(Cli::try_parse_from(arguments).is_err());
    }

    #[test]
    fn audio_and_format_follow_position() {
        assert_eq!(
            parse(&["-x", "-f", "mp4", "u"]).overrides().format,
            Some(Format::Mp4)
        );
        assert_eq!(
            parse(&["-f", "mp4", "-x", "u"]).overrides().format,
            Some(Format::Mp3)
        );
    }

    #[test]
    fn switch_pairs_follow_position() {
        assert_eq!(
            parse(&["--tags", "--no-tags", "u"]).overrides().tags,
            Some(false)
        );
        assert_eq!(
            parse(&["--no-tags", "--tags", "u"]).overrides().tags,
            Some(true)
        );
        assert_eq!(parse(&["u"]).overrides().tags, None);
    }

    #[test]
    fn bare_subs_means_english_and_never_eats_the_source() {
        let cli = parse(&["--subs", "https://a.example/v"]);
        assert_eq!(cli.subs, Some(SubtitleLanguages::english()));
        assert_eq!(cli.sources, ["https://a.example/v"]);
        let cli = parse(&["--subs=en,pt-BR", "u"]);
        assert_eq!(cli.subs.unwrap().as_slice(), ["en", "pt-BR"]);
    }

    #[test]
    fn no_subs_overrides_config_with_empty_list() {
        assert_eq!(
            parse(&["--no-subs", "u"]).overrides().subs,
            Some(SubtitleLanguages::none())
        );
        assert_eq!(
            parse(&["--no-subs", "--subs", "u"]).overrides().subs,
            Some(SubtitleLanguages::english())
        );
    }

    #[test]
    fn trim_value_may_start_with_a_dash() {
        let cli = parse(&["--trim", "-8:24", "u"]);
        assert_eq!(cli.trim.unwrap().end_ms(), Some(504_000));
    }

    #[test]
    fn short_switches_cluster() {
        let cli = parse(&["-xv", "u"]);
        assert!(cli.audio && cli.verbose);
    }

    #[test]
    fn double_dash_ends_options() {
        let cli = parse(&["--", "-x"]);
        assert_eq!(cli.sources, ["-x"]);
        assert!(!cli.audio);
    }
}

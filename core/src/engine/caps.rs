//! ffmpeg features grab relies on, how to read them from ffmpeg's listings,
//! and which of them a run needs (spec §11.1 `--doctor`, §11.2).

use std::fmt;

use crate::format::Format;
use crate::settings::Settings;

/// Which `ffmpeg -hide_banner -<listing>` output a capability appears in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listing {
    Encoders,
    Filters,
    Muxers,
}

impl Listing {
    pub const ALL: [Self; 3] = [Self::Encoders, Self::Filters, Self::Muxers];

    /// ffmpeg option that prints this listing.
    pub const fn flag(self) -> &'static str {
        match self {
            Self::Encoders => "-encoders",
            Self::Filters => "-filters",
            Self::Muxers => "-muxers",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Mp3Encoder,
    AacEncoder,
    /// Converts VP9 and AV1 video so every MP4 plays (spec §4.1 rule 5).
    H264Encoder,
    LoudnormFilter,
    MovTextEncoder,
    Mp4Muxer,
}

impl Capability {
    /// In the order `--doctor` reports them.
    pub const ALL: [Self; 6] = [
        Self::Mp3Encoder,
        Self::AacEncoder,
        Self::H264Encoder,
        Self::LoudnormFilter,
        Self::MovTextEncoder,
        Self::Mp4Muxer,
    ];

    /// Entry name in ffmpeg's listing.
    pub const fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Mp3Encoder => "libmp3lame",
            Self::AacEncoder => "aac",
            Self::H264Encoder => "libx264",
            Self::LoudnormFilter => "loudnorm",
            Self::MovTextEncoder => "mov_text",
            Self::Mp4Muxer => "mp4",
        }
    }

    pub const fn listing(self) -> Listing {
        match self {
            Self::Mp3Encoder | Self::AacEncoder | Self::H264Encoder | Self::MovTextEncoder => {
                Listing::Encoders
            }
            Self::LoudnormFilter => Listing::Filters,
            Self::Mp4Muxer => Listing::Muxers,
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Mp3Encoder => "MP3 encoder (libmp3lame)",
            Self::AacEncoder => "AAC encoder",
            Self::H264Encoder => "H.264 encoder (libx264)",
            Self::LoudnormFilter => "loudnorm filter",
            Self::MovTextEncoder => "mov_text subtitle encoder",
            Self::Mp4Muxer => "MP4 muxer",
        })
    }
}

/// True when `name` is in the name column of an ffmpeg listing. Entries
/// follow a line of dashes and read `<flags> <name> <description>`.
pub fn listing_has(listing: &str, name: &str) -> bool {
    let is_separator =
        |line: &str| line.trim().bytes().all(|byte| byte == b'-') && !line.trim().is_empty();
    listing
        .lines()
        .skip_while(|line| !is_separator(line))
        .skip(1)
        .any(|line| line.split_whitespace().nth(1) == Some(name))
}

/// ffmpeg capabilities a run needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirements {
    pub capabilities: Vec<Capability>,
}

impl Requirements {
    /// What the effective options need. Format-specific settings that do not
    /// apply to the format (subs for mp3, normalize for mp4) add nothing.
    pub fn for_settings(settings: &Settings) -> Self {
        let capabilities = match settings.format {
            // The video codec is only known after the transfer, so every MP4
            // run needs the H.264 encoder.
            Format::Mp4 if settings.subs.is_empty() => vec![
                Capability::AacEncoder,
                Capability::H264Encoder,
                Capability::Mp4Muxer,
            ],
            Format::Mp4 => vec![
                Capability::AacEncoder,
                Capability::H264Encoder,
                Capability::Mp4Muxer,
                Capability::MovTextEncoder,
            ],
            Format::Mp3 if settings.normalize => {
                vec![Capability::Mp3Encoder, Capability::LoudnormFilter]
            }
            Format::Mp3 => vec![Capability::Mp3Encoder],
        };
        Self { capabilities }
    }

    /// Everything `--doctor` checks.
    pub fn all() -> Self {
        Self {
            capabilities: Capability::ALL.to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Capability, Requirements, listing_has};
    use crate::config::FileConfig;
    use crate::format::Format;
    use crate::locations::Locations;
    use crate::settings::{CliOverrides, Settings};
    use crate::subs::SubtitleLanguages;

    const ENCODERS: &str = "\
Encoders:
 V..... = Video
 A..... = Audio
 ------
 A....D aac                  AAC (Advanced Audio Coding)
 A..... aac_at               aac (AudioToolbox) (codec aac)
 S..... mov_text             3GPP Timed Text subtitle
";
    const MUXERS: &str = "\
Formats:
 D.. = Demuxing supported
 .E. = Muxing supported
 ---
  E  ipod            iPod H.264 MP4 (MPEG-4 Part 14)
  E  mp4             MP4 (MPEG-4 Part 14)
";

    #[test]
    fn matches_the_name_column_exactly() {
        assert!(listing_has(ENCODERS, "aac"));
        assert!(listing_has(ENCODERS, "mov_text"));
        assert!(!listing_has(ENCODERS, "libmp3lame"));
        assert!(!listing_has(ENCODERS, "aac_a"));
        assert!(!listing_has(ENCODERS, "Video"));
        assert!(!listing_has(ENCODERS, "="));
        assert!(listing_has(MUXERS, "mp4"));
        assert!(!listing_has(MUXERS, "MP4"));
    }

    #[test]
    fn every_capability_names_its_listing_and_entry() {
        let found: Vec<_> = Capability::ALL
            .iter()
            .map(|capability| capability.ffmpeg_name())
            .collect();
        assert_eq!(
            found,
            [
                "libmp3lame",
                "aac",
                "libx264",
                "loudnorm",
                "mov_text",
                "mp4"
            ]
        );
        assert_eq!(Capability::LoudnormFilter.to_string(), "loudnorm filter");
    }

    fn settings(format: Format, subs: SubtitleLanguages, normalize: bool) -> Settings {
        let locations = Locations {
            home: "/h".into(),
            config_file: "/h/c.toml".into(),
            data_dir: "/h/d".into(),
            default_video_dir: "/h/v".into(),
            default_audio_dir: "/h/a".into(),
        };
        let file = FileConfig {
            format: Some(format),
            subs: Some(subs),
            normalize: Some(normalize),
            ..FileConfig::default()
        };
        Settings::resolve(CliOverrides::default(), file, &locations).unwrap()
    }

    #[test]
    fn requirements_follow_the_effective_options() {
        use Capability::*;
        let needs = |settings: &Settings| Requirements::for_settings(settings).capabilities;
        assert_eq!(
            needs(&settings(Format::Mp4, SubtitleLanguages::none(), false)),
            [AacEncoder, H264Encoder, Mp4Muxer]
        );
        assert_eq!(
            needs(&settings(Format::Mp4, SubtitleLanguages::english(), true)),
            [AacEncoder, H264Encoder, Mp4Muxer, MovTextEncoder]
        );
        assert_eq!(
            needs(&settings(Format::Mp3, SubtitleLanguages::english(), false)),
            [Mp3Encoder]
        );
        assert_eq!(
            needs(&settings(Format::Mp3, SubtitleLanguages::none(), true)),
            [Mp3Encoder, LoudnormFilter]
        );
        assert_eq!(Requirements::all().capabilities, Capability::ALL);
    }
}

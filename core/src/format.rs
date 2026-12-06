//! Output format, video quality and audio bitrate (spec §4).

use std::fmt;
use std::str::FromStr;

use crate::error::InvalidValue;

/// The container grab writes: MP4 video or MP3 audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Mp4,
    Mp3,
}

impl Format {
    pub const DEFAULT: Self = Self::Mp4;

    /// File extension without the dot; also the `{ext}` template value.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mp3 => "mp3",
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.extension())
    }
}

impl FromStr for Format {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "mp4" => Ok(Self::Mp4),
            "mp3" => Ok(Self::Mp3),
            _ => Err(InvalidValue::new("format", text, "expected mp4 or mp3")),
        }
    }
}

/// Requested video size, measured on the shorter side of the frame (§4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoQuality {
    Best,
    MaxShortSide(u16),
}

impl VideoQuality {
    pub const DEFAULT: Self = Self::MaxShortSide(1080);
}

impl fmt::Display for VideoQuality {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Best => formatter.write_str("best"),
            Self::MaxShortSide(pixels) => write!(formatter, "{pixels}"),
        }
    }
}

impl FromStr for VideoQuality {
    type Err = InvalidValue;

    // Matching the exact text (not `parse::<u16>`) rejects forms such as
    // "01080" or "+720" that the spec does not allow.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let pixels = match text {
            "best" => return Ok(Self::Best),
            "2160" => 2160,
            "1440" => 1440,
            "1080" => 1080,
            "720" => 720,
            "480" => 480,
            "360" => 360,
            _ => {
                return Err(InvalidValue::new(
                    "quality",
                    text,
                    "expected best, 2160, 1440, 1080, 720, 480 or 360",
                ));
            }
        };
        Ok(Self::MaxShortSide(pixels))
    }
}

/// MP3 constant bitrate in kbps (§4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioBitrate(u16);

impl AudioBitrate {
    pub const DEFAULT: Self = Self(320);

    pub const fn kbps(self) -> u16 {
        self.0
    }
}

impl fmt::Display for AudioBitrate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl FromStr for AudioBitrate {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "320" => Ok(Self(320)),
            "256" => Ok(Self(256)),
            "192" => Ok(Self(192)),
            "128" => Ok(Self(128)),
            _ => Err(InvalidValue::new(
                "bitrate",
                text,
                "expected 320, 256, 192 or 128",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_parses_both_values_and_rejects_others() {
        assert_eq!("mp4".parse::<Format>(), Ok(Format::Mp4));
        assert_eq!("mp3".parse::<Format>(), Ok(Format::Mp3));
        let error = "MP4".parse::<Format>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "invalid format 'MP4': expected mp4 or mp3"
        );
    }

    #[test]
    fn format_extension_matches_display() {
        assert_eq!(Format::Mp3.extension(), "mp3");
        assert_eq!(Format::Mp4.to_string(), "mp4");
    }

    #[test]
    fn quality_accepts_only_listed_values() {
        assert_eq!("best".parse::<VideoQuality>(), Ok(VideoQuality::Best));
        assert_eq!(
            "720".parse::<VideoQuality>(),
            Ok(VideoQuality::MaxShortSide(720))
        );
        assert!("1081".parse::<VideoQuality>().is_err());
        assert!("01080".parse::<VideoQuality>().is_err());
        assert_eq!(VideoQuality::DEFAULT.to_string(), "1080");
    }

    #[test]
    fn bitrate_accepts_only_listed_values() {
        assert_eq!(
            "192".parse::<AudioBitrate>().map(AudioBitrate::kbps),
            Ok(192)
        );
        assert!("160".parse::<AudioBitrate>().is_err());
        assert_eq!(AudioBitrate::DEFAULT.kbps(), 320);
    }
}

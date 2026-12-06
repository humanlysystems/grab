//! What sources resolve to: platforms, items and their streams, and the
//! failure codes of spec §8.5.

use std::fmt;

/// Site an item comes from, shown as its display name (spec §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Platform(String);

impl Platform {
    /// Display name for an engine site name such as `Youtube` or `Twitter`.
    /// Sites without a fixed name get their engine name with the first letter
    /// upper-cased and the characters of spec §5.4 replaced.
    pub fn from_site_name(site: &str) -> Self {
        let fixed = match site.to_ascii_lowercase().as_str() {
            "youtube" | "youtubetab" | "youtubeshorts" => Some("YouTube"),
            "tiktok" | "tiktokuser" | "vmtiktok" => Some("TikTok"),
            "instagram" | "instagramuser" | "instagramstory" => Some("Instagram"),
            "vimeo" | "vimeochannel" | "vimeouser" | "vimeoalbum" => Some("Vimeo"),
            "twitter" | "x" => Some("X"),
            "soundcloud" | "soundcloudset" | "soundclouduser" | "soundcloudplaylist" => {
                Some("SoundCloud")
            }
            _ => None,
        };
        match fixed {
            Some(name) => Self(name.to_owned()),
            None => Self(generic_display_name(site)),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn generic_display_name(site: &str) -> String {
    let cleaned: String = site
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            character if character.is_control() => '_',
            character => character,
        })
        .collect();
    let trimmed = cleaned.trim_matches([' ', '.']);
    let mut characters = trimmed.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => "Other".to_owned(),
    }
}

/// Why an item failed (spec §8.5). The names are part of the JSON contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureCode {
    InvalidSource,
    UnsupportedUrl,
    Unavailable,
    Private,
    LoginRequired,
    GeoBlocked,
    DrmProtected,
    MissingStream,
    UnsupportedMedia,
    InvalidTrim,
    InvalidName,
    PathTooLong,
    Network,
    DiskFull,
    WriteDenied,
    ProcessingError,
    LibraryError,
    EngineError,
    Cancelled,
}

impl FailureCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidSource => "invalid_source",
            Self::UnsupportedUrl => "unsupported_url",
            Self::Unavailable => "unavailable",
            Self::Private => "private",
            Self::LoginRequired => "login_required",
            Self::GeoBlocked => "geo_blocked",
            Self::DrmProtected => "drm_protected",
            Self::MissingStream => "missing_stream",
            Self::UnsupportedMedia => "unsupported_media",
            Self::InvalidTrim => "invalid_trim",
            Self::InvalidName => "invalid_name",
            Self::PathTooLong => "path_too_long",
            Self::Network => "network",
            Self::DiskFull => "disk_full",
            Self::WriteDenied => "write_denied",
            Self::ProcessingError => "processing_error",
            Self::LibraryError => "library_error",
            Self::EngineError => "engine_error",
            Self::Cancelled => "cancelled",
        }
    }
}

impl fmt::Display for FailureCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A failed item: a stable code and a human message that may change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemFailure {
    pub code: FailureCode,
    pub message: String,
}

impl ItemFailure {
    pub fn new(code: FailureCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ItemFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// Live state as the site reports it. Only a stream in progress and an
/// upcoming broadcast are refused (spec §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LiveStatus {
    #[default]
    NotLive,
    IsLive,
    IsUpcoming,
    WasLive,
}

impl LiveStatus {
    pub const fn is_downloadable(self) -> bool {
        !matches!(self, Self::IsLive | Self::IsUpcoming)
    }
}

/// Video codec families grab can copy into MP4 (spec §4.1 rule 2), ranked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vp9,
    /// Not reported, in a container whose video can be copied into MP4.
    Unknown,
    Other,
}

impl VideoCodec {
    /// From an engine codec string such as `avc1.640028` or `vp09.00.40.08`.
    pub fn from_engine(codec: &str) -> Self {
        let family = codec.split('.').next().unwrap_or("").to_ascii_lowercase();
        match family.as_str() {
            "avc1" | "avc3" | "h264" | "avc" => Self::H264,
            "hev1" | "hvc1" | "h265" | "hevc" => Self::Hevc,
            "av01" | "av1" => Self::Av1,
            "vp09" | "vp9" => Self::Vp9,
            _ => Self::Other,
        }
    }

    pub const fn fits_mp4(self) -> bool {
        !matches!(self, Self::Other)
    }
}

/// One stream the site offers. Unknown values are `None`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stream {
    pub id: String,
    /// `None` when the stream has no video.
    pub video_codec: Option<VideoCodec>,
    /// Engine audio codec name; `None` when the stream has no audio.
    pub audio_codec: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    /// Total bitrate in kbps.
    pub total_kbps: Option<f64>,
    /// Audio bitrate in kbps.
    pub audio_kbps: Option<f64>,
    /// `Some(true)` for HDR, `Some(false)` for SDR.
    pub hdr: Option<bool>,
    pub audio_rank: AudioTrackRank,
    pub drm: bool,
    pub size_bytes: Option<u64>,
}

impl Stream {
    pub const fn has_video(&self) -> bool {
        self.video_codec.is_some()
    }

    pub const fn has_audio(&self) -> bool {
        self.audio_codec.is_some()
    }

    /// Shorter side of the frame, which is the same before and after a
    /// 90-degree display rotation.
    pub fn short_side(&self) -> Option<u32> {
        Some(self.width?.min(self.height?))
    }

    pub fn audio_is_aac(&self) -> bool {
        self.audio_codec.as_deref().is_some_and(|codec| {
            let family = codec.split('.').next().unwrap_or("");
            family.eq_ignore_ascii_case("mp4a") || family.eq_ignore_ascii_case("aac")
        })
    }
}

/// How the site marks an audio track (spec §4.1 rule 6), best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum AudioTrackRank {
    Original,
    Default,
    #[default]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// One text track the site offers for a language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrack {
    pub language: String,
    pub format: String,
    pub url: String,
    /// An automatic track machine-translated from another language.
    pub translated: bool,
}

/// Everything grab needs to know about one item before downloading it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ItemInfo {
    pub platform: Option<Platform>,
    pub id: String,
    pub url: String,
    pub title: String,
    pub uploader: Option<String>,
    /// `YYYY-MM-DD`.
    pub upload_date: Option<String>,
    pub duration_s: Option<f64>,
    pub live: LiveStatus,
    pub streams: Vec<Stream>,
    pub thumbnails: Vec<Thumbnail>,
    pub subtitles: Vec<SubtitleTrack>,
    pub automatic_captions: Vec<SubtitleTrack>,
}

impl ItemInfo {
    pub fn platform(&self) -> Platform {
        self.platform
            .clone()
            .unwrap_or_else(|| Platform::from_site_name("generic"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_sites_get_their_display_names() {
        for (site, name) in [
            ("Youtube", "YouTube"),
            ("YoutubeTab", "YouTube"),
            ("TikTok", "TikTok"),
            ("Instagram", "Instagram"),
            ("Vimeo", "Vimeo"),
            ("Twitter", "X"),
            ("Soundcloud", "SoundCloud"),
        ] {
            assert_eq!(Platform::from_site_name(site).as_str(), name, "{site}");
        }
    }

    #[test]
    fn other_sites_are_capitalised_and_sanitised() {
        assert_eq!(
            Platform::from_site_name("dailymotion").as_str(),
            "Dailymotion"
        );
        assert_eq!(Platform::from_site_name("a/b:c").as_str(), "A_b_c");
        assert_eq!(Platform::from_site_name(" .").as_str(), "Other");
    }

    #[test]
    fn failure_codes_use_the_spec_names() {
        assert_eq!(FailureCode::LoginRequired.as_str(), "login_required");
        assert_eq!(FailureCode::DrmProtected.to_string(), "drm_protected");
    }

    #[test]
    fn codec_families_and_ranking() {
        assert_eq!(VideoCodec::from_engine("avc1.640028"), VideoCodec::H264);
        assert_eq!(VideoCodec::from_engine("hvc1.2.4.L153"), VideoCodec::Hevc);
        assert_eq!(VideoCodec::from_engine("av01.0.08M.08"), VideoCodec::Av1);
        assert_eq!(VideoCodec::from_engine("vp09.00.40.08"), VideoCodec::Vp9);
        assert_eq!(VideoCodec::from_engine("vp8"), VideoCodec::Other);
        assert!(VideoCodec::H264 < VideoCodec::Hevc && VideoCodec::Av1 < VideoCodec::Vp9);
    }

    #[test]
    fn short_side_ignores_rotation() {
        let stream = Stream {
            width: Some(1080),
            height: Some(1920),
            ..Stream::default()
        };
        assert_eq!(stream.short_side(), Some(1080));
    }

    #[test]
    fn only_upcoming_and_running_streams_are_refused() {
        assert!(LiveStatus::WasLive.is_downloadable());
        assert!(!LiveStatus::IsLive.is_downloadable());
        assert!(!LiveStatus::IsUpcoming.is_downloadable());
    }
}

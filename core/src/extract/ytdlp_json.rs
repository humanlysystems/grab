//! yt-dlp `-J` output: one item, or a collection listed with
//! `--flat-playlist`. The serde structs borrow from the JSON text; the model
//! types own their data because items outlive the engine's output.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::Deserialize;

use crate::media::{
    AudioTrackRank, ItemInfo, LiveStatus, Platform, Stream, SubtitleTrack, Thumbnail, VideoCodec,
};

use super::{Collection, Entry, Resolved};

#[derive(Deserialize)]
struct InfoJson<'a> {
    #[serde(rename = "_type", borrow, default)]
    kind: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    title: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    uploader: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    channel: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    upload_date: Option<Cow<'a, str>>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(borrow, default)]
    extractor_key: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    ie_key: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    webpage_url: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    url: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    live_status: Option<Cow<'a, str>>,
    #[serde(default)]
    is_live: Option<bool>,
    #[serde(borrow, default)]
    formats: Vec<FormatJson<'a>>,
    #[serde(borrow, default)]
    thumbnails: Vec<ThumbnailJson<'a>>,
    #[serde(borrow, default)]
    subtitles: BTreeMap<Cow<'a, str>, Vec<SubtitleJson<'a>>>,
    #[serde(borrow, default)]
    automatic_captions: BTreeMap<Cow<'a, str>, Vec<SubtitleJson<'a>>>,
    /// Collection entries; `null` entries are unavailable but still count
    /// for `--items` positions (spec §7.1).
    #[serde(borrow, default)]
    entries: Option<Vec<Option<InfoJson<'a>>>>,
}

#[derive(Deserialize)]
struct FormatJson<'a> {
    #[serde(borrow)]
    format_id: Cow<'a, str>,
    #[serde(borrow, default)]
    vcodec: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    acodec: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    ext: Option<Cow<'a, str>>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default)]
    fps: Option<f64>,
    #[serde(default)]
    tbr: Option<f64>,
    #[serde(default)]
    abr: Option<f64>,
    #[serde(borrow, default)]
    dynamic_range: Option<Cow<'a, str>>,
    #[serde(default)]
    language_preference: Option<f64>,
    #[serde(borrow, default)]
    format_note: Option<Cow<'a, str>>,
    #[serde(default)]
    has_drm: Option<serde_json::Value>,
    #[serde(default)]
    filesize: Option<f64>,
    #[serde(default)]
    filesize_approx: Option<f64>,
}

#[derive(Deserialize)]
struct ThumbnailJson<'a> {
    #[serde(borrow)]
    url: Cow<'a, str>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
}

#[derive(Deserialize)]
struct SubtitleJson<'a> {
    #[serde(borrow, default)]
    ext: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    url: Option<Cow<'a, str>>,
}

#[derive(Debug, thiserror::Error)]
#[error("unexpected engine output: {0}")]
pub struct UnexpectedOutput(String);

/// Parses the output of `-J --flat-playlist` for one source URL.
pub fn parse_resolved(json: &str, source_url: &str) -> Result<Resolved, UnexpectedOutput> {
    let info: InfoJson<'_> = parse(json)?;
    let is_collection =
        matches!(info.kind.as_deref(), Some("playlist" | "multi_video")) || info.entries.is_some();
    if !is_collection {
        return Ok(Resolved::Single(Box::new(item_info(info, source_url))));
    }
    let site = site_name(&info);
    let entries = info
        .entries
        .unwrap_or_default()
        .into_iter()
        .map(|entry| entry.map(|entry| collection_entry(entry, &site)))
        .collect();
    Ok(Resolved::Collection(Collection {
        title: owned_or(info.title, ""),
        entries,
    }))
}

/// Parses the output of `-J --no-playlist` for one item.
pub fn parse_item(json: &str, source_url: &str) -> Result<ItemInfo, UnexpectedOutput> {
    let info: InfoJson<'_> = parse(json)?;
    if info.entries.is_some() {
        return Err(UnexpectedOutput(
            "a collection inside a collection".to_owned(),
        ));
    }
    Ok(item_info(info, source_url))
}

fn parse(json: &str) -> Result<InfoJson<'_>, UnexpectedOutput> {
    serde_json::from_str(json.trim()).map_err(|error| UnexpectedOutput(error.to_string()))
}

fn site_name(info: &InfoJson<'_>) -> String {
    // copy: one short name per source
    owned_or(
        info.extractor_key.clone().or_else(|| info.ie_key.clone()),
        "generic",
    )
}

fn owned_or(text: Option<Cow<'_, str>>, fallback: &str) -> String {
    text.map_or_else(|| fallback.to_owned(), Cow::into_owned)
}

fn live_status(info: &InfoJson<'_>) -> LiveStatus {
    match info.live_status.as_deref() {
        Some("is_live") => LiveStatus::IsLive,
        Some("is_upcoming") => LiveStatus::IsUpcoming,
        Some("was_live" | "post_live") => LiveStatus::WasLive,
        _ if info.is_live == Some(true) => LiveStatus::IsLive,
        _ => LiveStatus::NotLive,
    }
}

fn collection_entry(info: InfoJson<'_>, collection_site: &str) -> Entry {
    let site = info
        .ie_key
        .as_deref()
        .or(info.extractor_key.as_deref())
        .unwrap_or(collection_site);
    let live = live_status(&info);
    // copy: entries outlive the collection's JSON text; a few strings each
    Entry {
        platform: Platform::from_site_name(site),
        id: owned_or(info.id, ""),
        url: owned_or(info.url.or(info.webpage_url), ""),
        title: info.title.map(Cow::into_owned),
        live,
    }
}

fn item_info(info: InfoJson<'_>, source_url: &str) -> ItemInfo {
    let platform = Platform::from_site_name(&site_name(&info));
    let live = live_status(&info);
    // copy: the item outlives the JSON text and moves to a worker thread
    ItemInfo {
        platform: Some(platform),
        id: owned_or(info.id, ""),
        url: owned_or(info.webpage_url, source_url),
        title: owned_or(info.title, ""),
        uploader: info.uploader.or(info.channel).map(Cow::into_owned),
        upload_date: info.upload_date.as_deref().and_then(iso_date),
        duration_s: info
            .duration
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0),
        live,
        streams: info.formats.into_iter().map(stream).collect(),
        thumbnails: info.thumbnails.into_iter().map(thumbnail).collect(),
        subtitles: subtitle_tracks(info.subtitles),
        automatic_captions: subtitle_tracks(info.automatic_captions),
    }
}

/// `20261206` → `2026-12-06`.
fn iso_date(compact: &str) -> Option<String> {
    let valid = compact.len() == 8 && compact.bytes().all(|byte| byte.is_ascii_digit());
    valid.then(|| format!("{}-{}-{}", &compact[..4], &compact[4..6], &compact[6..]))
}

/// Containers whose video, whatever the codec, can be copied into MP4.
const MP4_FAMILY: [&str; 3] = ["mp4", "m4v", "mov"];
const VIDEO_CONTAINERS: [&str; 9] = [
    "mp4", "m4v", "mov", "webm", "mkv", "flv", "avi", "ogv", "3gp",
];

/// yt-dlp writes `"none"` for a part a stream does not have and leaves the
/// codec out when it is unknown. An unknown video codec in an MP4-family
/// container fits MP4 and ranks after every known codec (spec §4.1).
fn video_codec(format: &FormatJson<'_>) -> Option<VideoCodec> {
    match format.vcodec.as_deref() {
        Some("none") => None,
        Some(codec) if !codec.is_empty() => Some(VideoCodec::from_engine(codec)),
        _ => {
            let ext = format.ext.as_deref().unwrap_or("");
            let has_frame = format.width.is_some() || format.height.is_some();
            if MP4_FAMILY.contains(&ext) {
                Some(VideoCodec::Unknown)
            } else if has_frame || VIDEO_CONTAINERS.contains(&ext) {
                Some(VideoCodec::Other)
            } else {
                None
            }
        }
    }
}

/// An unknown audio codec counts as audio that is converted, never copied.
fn audio_codec(format: &FormatJson<'_>) -> Option<String> {
    match format.acodec.as_deref() {
        Some("none") => None,
        Some(codec) if !codec.is_empty() => Some(codec.to_owned()),
        _ => Some("unknown".to_owned()),
    }
}

fn stream(format: FormatJson<'_>) -> Stream {
    let video_codec = video_codec(&format);
    let audio_codec = audio_codec(&format);
    let note = format
        .format_note
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let audio_rank = if format
        .language_preference
        .is_some_and(|preference| preference >= 10.0)
        || note.contains("original")
    {
        AudioTrackRank::Original
    } else if note.contains("default") {
        AudioTrackRank::Default
    } else {
        AudioTrackRank::Other
    };
    let drm = match format.has_drm {
        Some(serde_json::Value::Bool(flag)) => flag,
        // "maybe" counts as protected: grab never tries to work around DRM.
        Some(serde_json::Value::String(_)) => true,
        _ => false,
    };
    let hdr = format
        .dynamic_range
        .as_deref()
        .map(|range| !range.eq_ignore_ascii_case("SDR"));
    let pixels = |value: Option<f64>| {
        value
            .filter(|pixels| pixels.is_finite() && *pixels > 0.0)
            .map(|pixels| pixels as u32)
    };
    let bytes = format
        .filesize
        .or(format.filesize_approx)
        .filter(|size| size.is_finite() && *size >= 0.0)
        .map(|size| size as u64);
    Stream {
        id: format.format_id.into_owned(),
        video_codec,
        audio_codec,
        width: pixels(format.width),
        height: pixels(format.height),
        fps: format.fps.filter(|fps| fps.is_finite() && *fps > 0.0),
        total_kbps: format.tbr.filter(|kbps| kbps.is_finite() && *kbps > 0.0),
        audio_kbps: format.abr.filter(|kbps| kbps.is_finite() && *kbps > 0.0),
        hdr,
        audio_rank,
        drm,
        size_bytes: bytes,
    }
}

fn thumbnail(thumbnail: ThumbnailJson<'_>) -> Thumbnail {
    let pixels = |value: Option<f64>| {
        value
            .filter(|pixels| *pixels > 0.0)
            .map(|pixels| pixels as u32)
    };
    Thumbnail {
        url: thumbnail.url.into_owned(),
        width: pixels(thumbnail.width),
        height: pixels(thumbnail.height),
    }
}

fn subtitle_tracks(
    by_language: BTreeMap<Cow<'_, str>, Vec<SubtitleJson<'_>>>,
) -> Vec<SubtitleTrack> {
    let mut tracks = Vec::new();
    for (language, formats) in by_language {
        for format in formats {
            let (Some(ext), Some(url)) = (format.ext, format.url) else {
                continue;
            };
            // YouTube marks machine translations with a `tlang` parameter.
            let translated = url.contains("tlang=");
            tracks.push(SubtitleTrack {
                language: language.clone().into_owned(),
                format: ext.into_owned(),
                url: url.into_owned(),
                translated,
            });
        }
    }
    tracks
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO: &str = r#"{
        "_type": "video", "id": "aQ7f-k2Lw0c", "title": "Morning light",
        "uploader": "Ana", "upload_date": "20261130", "duration": 212.5,
        "extractor_key": "Youtube", "webpage_url": "https://www.youtube.com/watch?v=aQ7f-k2Lw0c",
        "live_status": "not_live",
        "formats": [
            {"format_id": "140", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 129.5,
             "format_note": "medium, original (default)", "language_preference": 10, "filesize": 3400000},
            {"format_id": "137", "vcodec": "avc1.640028", "acodec": "none", "width": 1920, "height": 1080,
             "fps": 30, "tbr": 4400.1, "dynamic_range": "SDR", "filesize_approx": 120000000},
            {"format_id": "sb0", "vcodec": "none", "acodec": "none"},
            {"format_id": "drm1", "vcodec": "avc1", "acodec": "none", "width": 1920, "height": 1080, "has_drm": true}
        ],
        "thumbnails": [{"url": "https://i.example/a.jpg", "width": 120, "height": 90},
                       {"url": "https://i.example/b.webp"}],
        "subtitles": {"en": [{"ext": "vtt", "url": "https://s.example/en.vtt"}]},
        "automatic_captions": {"de": [{"ext": "srt", "url": "https://s.example/x?tlang=de"}]}
    }"#;

    #[test]
    fn unknown_codecs_follow_the_container() {
        let json = r#"{"id": "b", "formats": [
            {"format_id": "0", "ext": "ogv", "width": 533, "height": 300},
            {"format_id": "1", "ext": "mp4", "width": 640, "height": 360},
            {"format_id": "2", "ext": "mp3"},
            {"format_id": "3", "ext": "mhtml", "vcodec": "none", "acodec": "none"}
        ]}"#;
        let info = parse_item(json, "u").unwrap();
        let codecs: Vec<_> = info
            .streams
            .iter()
            .map(|stream| stream.video_codec)
            .collect();
        assert_eq!(
            codecs,
            [
                Some(VideoCodec::Other),
                Some(VideoCodec::Unknown),
                None,
                None
            ]
        );
        assert!(info.streams[1].has_audio() && !info.streams[1].audio_is_aac());
        assert!(info.streams[2].has_audio());
        assert!(!info.streams[3].has_audio());
    }

    #[test]
    fn single_item_keeps_metadata_and_streams() {
        let Resolved::Single(info) = parse_resolved(VIDEO, "https://youtu.be/x").unwrap() else {
            panic!("expected a single item");
        };
        assert_eq!(info.platform().as_str(), "YouTube");
        assert_eq!(info.id, "aQ7f-k2Lw0c");
        assert_eq!(info.upload_date.as_deref(), Some("2026-11-30"));
        assert_eq!(info.duration_s, Some(212.5));
        assert_eq!(info.streams.len(), 4);
        let audio = &info.streams[0];
        assert!(!audio.has_video() && audio.has_audio() && audio.audio_is_aac());
        assert_eq!(audio.audio_rank, AudioTrackRank::Original);
        let video = &info.streams[1];
        assert_eq!(video.video_codec, Some(VideoCodec::H264));
        assert_eq!((video.short_side(), video.hdr), (Some(1080), Some(false)));
        assert_eq!(video.size_bytes, Some(120_000_000));
        assert!(!info.streams[2].has_video() && !info.streams[2].has_audio());
        assert!(info.streams[3].drm);
        assert_eq!(info.thumbnails[1].width, None);
        assert_eq!(info.subtitles[0].format, "vtt");
        assert!(info.automatic_captions[0].translated);
    }

    #[test]
    fn flat_collection_keeps_positions_of_unavailable_entries() {
        let json = r#"{"_type": "playlist", "title": "Live sets", "extractor_key": "YoutubeTab",
            "entries": [
                {"_type": "url", "ie_key": "Youtube", "id": "a1", "url": "https://www.youtube.com/watch?v=a1", "title": "One"},
                null,
                {"_type": "url", "ie_key": "Youtube", "id": "a3", "url": "https://www.youtube.com/watch?v=a3", "live_status": "is_upcoming"}
            ]}"#;
        let Resolved::Collection(collection) = parse_resolved(json, "https://x").unwrap() else {
            panic!("expected a collection");
        };
        assert_eq!(collection.title, "Live sets");
        assert_eq!(collection.entries.len(), 3);
        assert!(collection.entries[1].is_none());
        let first = collection.entries[0].as_ref().unwrap();
        assert_eq!(
            (first.platform.as_str(), first.id.as_str()),
            ("YouTube", "a1")
        );
        assert_eq!(
            collection.entries[2].as_ref().unwrap().live,
            LiveStatus::IsUpcoming
        );
    }

    #[test]
    fn missing_values_stay_unknown() {
        let info = parse_item(r#"{"id": "z", "formats": []}"#, "https://e.example/z").unwrap();
        assert_eq!(info.url, "https://e.example/z");
        assert_eq!(
            (&info.uploader, &info.upload_date, info.duration_s),
            (&None, &None, None)
        );
        assert_eq!(info.platform().as_str(), "Generic");
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_resolved("WARNING: x", "u").is_err());
        assert!(parse_item(r#"{"entries": []}"#, "u").is_err());
    }
}

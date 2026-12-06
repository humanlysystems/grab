//! Choosing what to download for an item: streams (spec §4.1, §4.2),
//! subtitle tracks (§6.2) and the cover image (§6.3). Pure functions.

use std::cmp::Ordering;

use crate::format::{AudioBitrate, VideoQuality};
use crate::media::{FailureCode, ItemFailure, ItemInfo, Stream, SubtitleTrack, Thumbnail};

/// Streams chosen for one item.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection<'a> {
    /// The video stream (mp4 only). It may carry the audio too.
    pub video: Option<&'a Stream>,
    /// `None` means a silent MP4.
    pub audio: Option<&'a Stream>,
    /// `1080p` or `320k` style (spec §5.3 `{quality}`).
    pub quality_label: String,
    /// Selected audio is not AAC and is converted to AAC 192 kbps.
    pub audio_needs_aac: bool,
    /// Media bytes to download, when every selected stream has a size.
    pub download_bytes: Option<u64>,
    pub warnings: Vec<String>,
}

impl Selection<'_> {
    /// Distinct engine stream IDs to download, video first.
    pub fn stream_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = Vec::with_capacity(2);
        for stream in [self.video, self.audio].into_iter().flatten() {
            if !ids.contains(&stream.id.as_str()) {
                ids.push(&stream.id);
            }
        }
        ids
    }
}

/// Spec §4.1.
pub fn select_mp4(streams: &[Stream], quality: VideoQuality) -> Result<Selection<'_>, ItemFailure> {
    let with_video: Vec<&Stream> = streams.iter().filter(|stream| stream.has_video()).collect();
    if with_video.is_empty() {
        return Err(ItemFailure::new(
            FailureCode::MissingStream,
            "no video stream",
        ));
    }
    if with_video.iter().all(|stream| stream.drm) {
        return Err(ItemFailure::new(
            FailureCode::DrmProtected,
            "every video stream is DRM-protected",
        ));
    }
    let candidates: Vec<&Stream> = with_video
        .into_iter()
        .filter(|stream| !stream.drm && stream.short_side().is_some())
        .filter(|stream| stream.video_codec.is_some_and(|codec| codec.fits_mp4()))
        .collect();
    let target = target_size(&candidates, quality).ok_or_else(|| {
        ItemFailure::new(
            FailureCode::UnsupportedMedia,
            "no video stream in a codec that fits MP4",
        )
    })?;
    let video = candidates
        .into_iter()
        .filter(|stream| stream.short_side() == Some(target))
        .min_by(|left, right| compare_video(left, right))
        .expect("the target size comes from a candidate");
    let audio = best_audio(streams).or(video.has_audio().then_some(video));
    let download_bytes = sum_sizes([Some(video), audio]);
    Ok(Selection {
        video: Some(video),
        audio,
        quality_label: format!("{target}p"),
        audio_needs_aac: audio.is_some_and(|audio| !audio.audio_is_aac()),
        download_bytes,
        warnings: Vec::new(),
    })
}

/// Spec §4.2.
pub fn select_mp3(streams: &[Stream], bitrate: AudioBitrate) -> Result<Selection<'_>, ItemFailure> {
    let with_audio: Vec<&Stream> = streams.iter().filter(|stream| stream.has_audio()).collect();
    if with_audio.is_empty() {
        return Err(ItemFailure::new(
            FailureCode::MissingStream,
            "no audio stream",
        ));
    }
    if with_audio.iter().all(|stream| stream.drm) {
        return Err(ItemFailure::new(
            FailureCode::DrmProtected,
            "every audio stream is DRM-protected",
        ));
    }
    // An item with only combined streams (common on short-video sites) is
    // still converted: its audio is taken from the best combined stream.
    let audio = best_audio(streams)
        .or_else(|| {
            with_audio
                .into_iter()
                .filter(|stream| !stream.drm)
                .min_by(|left, right| compare_audio(left, right))
        })
        .expect("a stream without DRM has audio");
    let mut warnings = Vec::new();
    if let Some(source_kbps) = audio
        .audio_kbps
        .or(audio.total_kbps.filter(|_| !audio.has_video()))
    {
        if source_kbps < f64::from(bitrate.kbps()) {
            warnings.push(format!(
                "source audio is {} kbps; {} kbps output adds no quality",
                source_kbps.round() as u64,
                bitrate.kbps()
            ));
        }
    }
    Ok(Selection {
        video: None,
        audio: Some(audio),
        quality_label: format!("{}k", bitrate.kbps()),
        audio_needs_aac: false,
        download_bytes: audio.size_bytes,
        warnings,
    })
}

/// Rule 3: `best` is the largest size; a number is the largest size not
/// above it, else the smallest size there is.
fn target_size(candidates: &[&Stream], quality: VideoQuality) -> Option<u32> {
    let sizes = candidates.iter().filter_map(|stream| stream.short_side());
    match quality {
        VideoQuality::Best => sizes.max(),
        VideoQuality::MaxShortSide(limit) => {
            let limit = u32::from(limit);
            let fitting = candidates
                .iter()
                .filter_map(|stream| stream.short_side())
                .filter(|size| *size <= limit)
                .max();
            fitting.or_else(|| sizes.min())
        }
    }
}

/// Rule 4 as an ordering where the preferred stream is smallest.
fn compare_video(left: &Stream, right: &Stream) -> Ordering {
    left.video_codec
        .cmp(&right.video_codec)
        .then_with(|| hdr_rank(left.hdr).cmp(&hdr_rank(right.hdr)))
        .then_with(|| higher_first(left.fps, right.fps))
        .then_with(|| higher_first(left.total_kbps, right.total_kbps))
        .then_with(|| left.id.cmp(&right.id))
}

/// Rule 6: original track, then default track, then the rest; then higher
/// bitrate; then the smallest stream ID.
fn compare_audio(left: &Stream, right: &Stream) -> Ordering {
    left.audio_rank
        .cmp(&right.audio_rank)
        .then_with(|| higher_first(audio_kbps(left), audio_kbps(right)))
        .then_with(|| left.id.cmp(&right.id))
}

fn audio_kbps(stream: &Stream) -> Option<f64> {
    stream
        .audio_kbps
        .or(stream.total_kbps.filter(|_| !stream.has_video()))
}

/// Best audio-only stream without DRM.
fn best_audio(streams: &[Stream]) -> Option<&Stream> {
    streams
        .iter()
        .filter(|stream| stream.has_audio() && !stream.has_video() && !stream.drm)
        .min_by(|left, right| compare_audio(left, right))
}

/// SDR, then HDR, then unknown.
fn hdr_rank(hdr: Option<bool>) -> u8 {
    match hdr {
        Some(false) => 0,
        Some(true) => 1,
        None => 2,
    }
}

/// Higher values first; an unknown value after every known one.
fn higher_first(left: Option<f64>, right: Option<f64>) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => right.total_cmp(&left),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn sum_sizes<'a>(streams: impl IntoIterator<Item = Option<&'a Stream>>) -> Option<u64> {
    let mut seen: Vec<&str> = Vec::with_capacity(2);
    let mut total = 0u64;
    for stream in streams.into_iter().flatten() {
        if !seen.contains(&stream.id.as_str()) {
            seen.push(&stream.id);
            total = total.checked_add(stream.size_bytes?)?;
        }
    }
    Some(total)
}

/// Subtitle tracks to fetch for an item (spec §6.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubtitlePlan {
    /// `(requested tag, the site's language key)` in request order.
    pub tracks: Vec<(String, String)>,
    /// At least one tag is served by an automatic track.
    pub automatic: bool,
    pub warnings: Vec<String>,
}

pub fn plan_subtitles(info: &ItemInfo, requested: &[String]) -> SubtitlePlan {
    let mut plan = SubtitlePlan::default();
    for tag in requested {
        let exact = |track: &&SubtitleTrack| track.language.eq_ignore_ascii_case(tag);
        if let Some(track) = info.subtitles.iter().find(exact) {
            plan.tracks.push((tag.clone(), track.language.clone()));
        } else if let Some(track) = info
            .automatic_captions
            .iter()
            .filter(|track| !track.translated)
            .find(exact)
        {
            plan.automatic = true;
            plan.tracks.push((tag.clone(), track.language.clone()));
            plan.warnings
                .push(format!("using automatic subtitles for {tag}"));
        } else {
            plan.warnings.push(format!("no subtitles for {tag}"));
        }
    }
    plan
}

/// Largest-area thumbnail (spec §6.3). Without sizes, the site's last
/// listed one, which the engine orders as its preferred.
pub fn largest_thumbnail(thumbnails: &[Thumbnail]) -> Option<&Thumbnail> {
    let area = |thumbnail: &Thumbnail| {
        u64::from(thumbnail.width.unwrap_or(0)) * u64::from(thumbnail.height.unwrap_or(0))
    };
    // `max_by` returns the last of equal elements.
    thumbnails
        .iter()
        .max_by(|left, right| area(left).cmp(&area(right)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{AudioTrackRank, VideoCodec};

    fn video(id: &str, codec: VideoCodec, width: u32, height: u32) -> Stream {
        Stream {
            id: id.to_owned(),
            video_codec: Some(codec),
            width: Some(width),
            height: Some(height),
            hdr: Some(false),
            ..Stream::default()
        }
    }

    fn audio(id: &str, codec: &str, kbps: f64, rank: AudioTrackRank) -> Stream {
        Stream {
            id: id.to_owned(),
            audio_codec: Some(codec.to_owned()),
            audio_kbps: Some(kbps),
            audio_rank: rank,
            ..Stream::default()
        }
    }

    fn quality(text: &str) -> VideoQuality {
        text.parse().unwrap()
    }

    #[test]
    fn target_size_is_the_largest_not_above_the_limit() {
        let streams = [
            video("a", VideoCodec::H264, 1920, 1080),
            video("b", VideoCodec::H264, 1280, 720),
            video("c", VideoCodec::H264, 3840, 2160),
        ];
        let pick = |text| {
            select_mp4(&streams, quality(text))
                .unwrap()
                .video
                .unwrap()
                .id
                .clone()
        };
        assert_eq!(pick("1080"), "a");
        assert_eq!(pick("1440"), "a");
        assert_eq!(pick("best"), "c");
        assert_eq!(pick("720"), "b");
        // Every size is larger than 360: the smallest one is used.
        assert_eq!(pick("360"), "b");
    }

    #[test]
    fn portrait_video_is_measured_on_its_short_side() {
        let streams = [video("p", VideoCodec::H264, 1080, 1920)];
        let selection = select_mp4(&streams, quality("1080")).unwrap();
        assert_eq!(selection.quality_label, "1080p");
    }

    #[test]
    fn ties_break_on_codec_range_fps_bitrate_then_id() {
        let mut hevc = video("h", VideoCodec::Hevc, 1920, 1080);
        hevc.fps = Some(60.0);
        let mut h264_hdr = video("x", VideoCodec::H264, 1920, 1080);
        h264_hdr.hdr = Some(true);
        let mut h264_30 = video("y", VideoCodec::H264, 1920, 1080);
        h264_30.fps = Some(30.0);
        let mut h264_60_low = video("z", VideoCodec::H264, 1920, 1080);
        h264_60_low.fps = Some(60.0);
        h264_60_low.total_kbps = Some(1000.0);
        let mut h264_60_high = video("w", VideoCodec::H264, 1920, 1080);
        h264_60_high.fps = Some(60.0);
        h264_60_high.total_kbps = Some(2000.0);
        let mut h264_60_unknown_rate = video("v", VideoCodec::H264, 1920, 1080);
        h264_60_unknown_rate.fps = Some(60.0);
        let streams = [
            hevc,
            h264_hdr,
            h264_30,
            h264_60_low,
            h264_60_unknown_rate,
            h264_60_high,
        ];
        let selection = select_mp4(&streams, quality("1080")).unwrap();
        assert_eq!(selection.video.unwrap().id, "w");
        let same = [
            video("b2", VideoCodec::Vp9, 640, 360),
            video("b1", VideoCodec::Vp9, 640, 360),
        ];
        assert_eq!(
            select_mp4(&same, quality("360")).unwrap().video.unwrap().id,
            "b1"
        );
    }

    #[test]
    fn audio_prefers_original_then_default_then_bitrate() {
        let streams = [
            video("v", VideoCodec::H264, 1280, 720),
            audio("dub", "mp4a.40.2", 256.0, AudioTrackRank::Other),
            audio("def", "opus", 160.0, AudioTrackRank::Default),
            audio("orig-low", "mp4a.40.2", 48.0, AudioTrackRank::Original),
            audio("orig-high", "mp4a.40.2", 128.0, AudioTrackRank::Original),
        ];
        let selection = select_mp4(&streams, quality("720")).unwrap();
        assert_eq!(selection.audio.unwrap().id, "orig-high");
        assert!(!selection.audio_needs_aac);
        assert_eq!(selection.stream_ids(), ["v", "orig-high"]);
    }

    #[test]
    fn non_aac_audio_is_converted() {
        let streams = [
            video("v", VideoCodec::Vp9, 1280, 720),
            audio("o", "opus", 160.0, AudioTrackRank::Other),
        ];
        assert!(
            select_mp4(&streams, quality("720"))
                .unwrap()
                .audio_needs_aac
        );
    }

    #[test]
    fn combined_stream_supplies_its_own_audio_and_silent_video_stays_silent() {
        let mut combined = video("c", VideoCodec::H264, 1280, 720);
        combined.audio_codec = Some("mp4a.40.2".to_owned());
        let streams = [combined];
        let selection = select_mp4(&streams, quality("720")).unwrap();
        assert_eq!(selection.stream_ids(), ["c"]);
        let silent = [video("s", VideoCodec::H264, 1280, 720)];
        assert_eq!(select_mp4(&silent, quality("720")).unwrap().audio, None);
    }

    #[test]
    fn mp4_failure_codes() {
        let audio_only = [audio("a", "opus", 128.0, AudioTrackRank::Other)];
        assert_eq!(
            select_mp4(&audio_only, VideoQuality::Best)
                .unwrap_err()
                .code,
            FailureCode::MissingStream
        );
        let vp8 = [video("v", VideoCodec::Other, 640, 360)];
        assert_eq!(
            select_mp4(&vp8, VideoQuality::Best).unwrap_err().code,
            FailureCode::UnsupportedMedia
        );
        let mut locked = video("d", VideoCodec::H264, 640, 360);
        locked.drm = true;
        assert_eq!(
            select_mp4(&[locked], VideoQuality::Best).unwrap_err().code,
            FailureCode::DrmProtected
        );
        let mut unknown_size = video("u", VideoCodec::H264, 1, 1);
        unknown_size.width = None;
        assert_eq!(
            select_mp4(&[unknown_size], VideoQuality::Best)
                .unwrap_err()
                .code,
            FailureCode::UnsupportedMedia
        );
    }

    #[test]
    fn download_bytes_need_every_size() {
        let mut v = video("v", VideoCodec::H264, 1280, 720);
        v.size_bytes = Some(1000);
        let mut a = audio("a", "mp4a", 128.0, AudioTrackRank::Other);
        a.size_bytes = Some(200);
        let streams = [v.clone(), a];
        assert_eq!(
            select_mp4(&streams, quality("720")).unwrap().download_bytes,
            Some(1200)
        );
        let streams = [v, audio("b", "mp4a", 128.0, AudioTrackRank::Other)];
        assert_eq!(
            select_mp4(&streams, quality("720")).unwrap().download_bytes,
            None
        );
    }

    #[test]
    fn mp3_warns_about_low_source_bitrate_only_when_known() {
        let bitrate: AudioBitrate = "320".parse().unwrap();
        let streams = [audio("a", "opus", 129.6, AudioTrackRank::Other)];
        let selection = select_mp3(&streams, bitrate).unwrap();
        assert_eq!(selection.quality_label, "320k");
        assert_eq!(
            selection.warnings,
            ["source audio is 130 kbps; 320 kbps output adds no quality"]
        );
        let mut unknown = audio("u", "opus", 1.0, AudioTrackRank::Other);
        unknown.audio_kbps = None;
        assert!(select_mp3(&[unknown], bitrate).unwrap().warnings.is_empty());
    }

    #[test]
    fn mp3_uses_combined_streams_when_there_is_no_audio_only_stream() {
        let mut combined = video("c", VideoCodec::H264, 720, 1280);
        combined.audio_codec = Some("mp4a.40.2".to_owned());
        let streams = [combined];
        let selection = select_mp3(&streams, AudioBitrate::DEFAULT).unwrap();
        assert_eq!(selection.stream_ids(), ["c"]);
        let silent = [video("s", VideoCodec::H264, 1, 1)];
        assert_eq!(
            select_mp3(&silent, AudioBitrate::DEFAULT).unwrap_err().code,
            FailureCode::MissingStream
        );
        let mut locked = audio("d", "mp4a", 128.0, AudioTrackRank::Other);
        locked.drm = true;
        assert_eq!(
            select_mp3(&[locked], AudioBitrate::DEFAULT)
                .unwrap_err()
                .code,
            FailureCode::DrmProtected
        );
    }

    fn track(language: &str, translated: bool) -> SubtitleTrack {
        SubtitleTrack {
            language: language.to_owned(),
            format: "vtt".to_owned(),
            url: String::new(),
            translated,
        }
    }

    #[test]
    fn subtitles_prefer_uploaded_then_untranslated_automatic() {
        let info = ItemInfo {
            subtitles: vec![track("en", false), track("en-US", false)],
            automatic_captions: vec![track("de", false), track("fr", true), track("pt-BR", false)],
            ..ItemInfo::default()
        };
        let requested = ["en", "de", "fr", "pt-BR", "es"].map(str::to_owned);
        let plan = plan_subtitles(&info, &requested);
        let tags: Vec<&str> = plan.tracks.iter().map(|(tag, _)| tag.as_str()).collect();
        assert_eq!(tags, ["en", "de", "pt-BR"]);
        assert!(plan.automatic);
        assert_eq!(
            plan.warnings,
            [
                "using automatic subtitles for de",
                "no subtitles for fr",
                "using automatic subtitles for pt-BR",
                "no subtitles for es"
            ]
        );
    }

    #[test]
    fn largest_thumbnail_by_area() {
        let thumbnail = |url: &str, size: Option<(u32, u32)>| Thumbnail {
            url: url.to_owned(),
            width: size.map(|(width, _)| width),
            height: size.map(|(_, height)| height),
        };
        let thumbnails = [
            thumbnail("small", Some((120, 90))),
            thumbnail("big", Some((1280, 720))),
            thumbnail("unknown", None),
        ];
        assert_eq!(largest_thumbnail(&thumbnails).unwrap().url, "big");
        let without_sizes = [thumbnail("first", None), thumbnail("last", None)];
        assert_eq!(largest_thumbnail(&without_sizes).unwrap().url, "last");
        assert!(largest_thumbnail(&[]).is_none());
    }
}

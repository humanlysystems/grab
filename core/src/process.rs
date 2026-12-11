//! ffmpeg work after a transfer (spec §6): merging into MP4, encoding MP3,
//! trimming, subtitles, cover images, tags and loudness. Argument lists are
//! built by pure functions; [`Ffmpeg`] runs them.

use std::ffi::{OsStr, OsString};
use std::path::Path;

use serde::Deserialize;

use crate::cancel::CancelFlag;
use crate::engine::command::{OutputStream, StreamingError, isolated_command, run_streaming};
use crate::extract::ytdlp::EnvReader;
use crate::format::AudioBitrate;
use crate::media::{FailureCode, ItemFailure};

/// Spec §6.5 targets.
const LOUDNESS_TARGET: &str = "I=-14:TP=-1:LRA=11";
const AAC_BITRATE: &str = "192k";
const MP3_SAMPLE_RATE: &str = "48000";
/// Spec §4.1 rule 5. CRF 20 is close to the source at these sizes;
/// `veryfast` keeps a long video's conversion in minutes, not hours.
const H264_ENCODE: [&str; 8] = [
    "-c:v:0",
    "libx264",
    "-preset",
    "veryfast",
    "-crf",
    "20",
    "-pix_fmt:v:0",
    "yuv420p",
];

/// Metadata written into the file (spec §6.4); unknown fields are left out.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tags<'a> {
    pub title: &'a str,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    /// `(index, collection size)`.
    pub track: Option<(u32, u32)>,
    pub date: Option<&'a str>,
    pub comment: &'a str,
}

/// Trim bounds in seconds. `end: None` keeps everything after `start`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub start_s: f64,
    pub end_s: Option<f64>,
}

/// What the MP4 merge does with the video (spec §4.1 rule 5). Every MP4
/// must open in QuickTime, Finder and iOS previews and the Windows players,
/// which only reliably decode H.264 and `hvc1`-tagged HEVC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoHandling {
    Copy,
    /// HEVC copied with the `hvc1` tag; Apple players refuse `hev1`.
    CopyAsHvc1,
    /// VP9, AV1 or an unnamed codec, re-encoded once to 8-bit H.264.
    ConvertToH264,
}

impl VideoHandling {
    /// From the codec name ffprobe reports for the downloaded file. The file
    /// is trusted over the site's listing, which can leave the codec out.
    pub fn for_codec(codec_name: &str) -> Self {
        match codec_name.trim() {
            "h264" => Self::Copy,
            "hevc" => Self::CopyAsHvc1,
            _ => Self::ConvertToH264,
        }
    }
}

/// Inputs and options of the MP4 merge.
#[derive(Debug, Clone)]
pub struct Mp4Job<'a> {
    pub video: &'a Path,
    /// A separate audio file; `None` uses the video file's own audio when
    /// `audio_in_video` is set, else the result is silent.
    pub audio: Option<&'a Path>,
    pub audio_in_video: bool,
    pub video_handling: VideoHandling,
    pub audio_to_aac: bool,
    /// Already moved to points where the video can start decoding.
    pub trim: Option<Bounds>,
    /// `(language tag, SRT file)` in list order.
    pub subtitles: &'a [(String, std::path::PathBuf)],
    pub cover: Option<&'a Path>,
    pub tags: Option<Tags<'a>>,
    pub output: &'a Path,
}

/// Inputs and options of the MP3 encode.
#[derive(Debug, Clone)]
pub struct Mp3Job<'a> {
    pub audio: &'a Path,
    pub bitrate: AudioBitrate,
    pub trim: Option<Bounds>,
    pub loudness: Option<&'a LoudnessMeasurement>,
    pub cover: Option<&'a Path>,
    pub tags: Option<Tags<'a>>,
    pub output: &'a Path,
}

fn base_arguments() -> Vec<OsString> {
    [
        "-hide_banner",
        "-nostdin",
        "-nostats",
        "-loglevel",
        "error",
        "-y",
    ]
    .map(OsString::from)
    .to_vec()
}

fn push(arguments: &mut Vec<OsString>, items: &[&str]) {
    arguments.extend(items.iter().map(OsString::from));
}

fn push_input(arguments: &mut Vec<OsString>, path: &Path, seek: Option<Bounds>) {
    if let Some(bounds) = seek {
        push(arguments, &["-ss", &seconds(bounds.start_s)]);
        if let Some(end) = bounds.end_s {
            push(arguments, &["-to", &seconds(end)]);
        }
    }
    arguments.push("-i".into());
    arguments.push(path.as_os_str().to_owned());
}

fn seconds(value: f64) -> String {
    format!("{value:.3}")
}

fn push_tags(arguments: &mut Vec<OsString>, tags: &Tags<'_>) {
    let mut add = |key: &str, value: &str| {
        arguments.push("-metadata".into());
        arguments.push(format!("{key}={value}").into());
    };
    add("title", tags.title);
    if let Some(artist) = tags.artist {
        add("artist", artist);
    }
    if let Some(album) = tags.album {
        add("album", album);
    }
    if let Some((index, count)) = tags.track {
        add("track", &format!("{index}/{count}"));
    }
    if let Some(date) = tags.date {
        add("date", date);
    }
    add("comment", tags.comment);
}

/// Video copied or converted to H.264, audio copied or converted to AAC,
/// subtitles as `mov_text`.
pub fn mp4_arguments(job: &Mp4Job<'_>) -> Vec<OsString> {
    let mut arguments = base_arguments();
    push_input(&mut arguments, job.video, job.trim);
    let mut next_input = 1;
    let audio_map = match job.audio {
        Some(audio) => {
            push_input(&mut arguments, audio, job.trim);
            next_input += 1;
            Some("1:a:0".to_owned())
        }
        None if job.audio_in_video => Some("0:a:0".to_owned()),
        None => None,
    };
    let subtitle_inputs: Vec<usize> = job
        .subtitles
        .iter()
        .map(|(_, path)| {
            push_input(&mut arguments, path, job.trim);
            next_input += 1;
            next_input - 1
        })
        .collect();
    let cover_input = job.cover.map(|cover| {
        push_input(&mut arguments, cover, None);
        next_input
    });
    push(&mut arguments, &["-map", "0:v:0"]);
    if let Some(map) = &audio_map {
        push(&mut arguments, &["-map", map]);
    }
    for input in &subtitle_inputs {
        push(&mut arguments, &["-map", &format!("{input}:s:0")]);
    }
    if let Some(input) = cover_input {
        push(&mut arguments, &["-map", &format!("{input}:v:0")]);
        push(&mut arguments, &["-disposition:v:1", "attached_pic"]);
    }
    match job.video_handling {
        VideoHandling::Copy => push(&mut arguments, &["-c:v", "copy"]),
        VideoHandling::CopyAsHvc1 => push(&mut arguments, &["-c:v", "copy", "-tag:v:0", "hvc1"]),
        VideoHandling::ConvertToH264 => {
            push(&mut arguments, &H264_ENCODE);
            // The cover image is the second video stream; it stays a JPEG.
            if cover_input.is_some() {
                push(&mut arguments, &["-c:v:1", "copy"]);
            }
        }
    }
    if audio_map.is_some() {
        if job.audio_to_aac {
            push(&mut arguments, &["-c:a", "aac", "-b:a", AAC_BITRATE]);
        } else {
            push(&mut arguments, &["-c:a", "copy"]);
        }
    }
    if !job.subtitles.is_empty() {
        push(&mut arguments, &["-c:s", "mov_text"]);
        for (position, (tag, _)) in job.subtitles.iter().enumerate() {
            push(
                &mut arguments,
                &[
                    &format!("-metadata:s:s:{position}"),
                    &format!("language={tag}"),
                    &format!("-metadata:s:s:{position}"),
                    &format!("handler_name={tag}"),
                ],
            );
        }
    }
    if let Some(tags) = &job.tags {
        push_tags(&mut arguments, tags);
    }
    push(&mut arguments, &["-movflags", "+faststart", "-f", "mp4"]);
    arguments.push(job.output.as_os_str().to_owned());
    arguments
}

/// Decoded once, trimmed to exact samples, normalised, encoded once.
pub fn mp3_arguments(job: &Mp3Job<'_>) -> Vec<OsString> {
    let mut arguments = base_arguments();
    push_input(&mut arguments, job.audio, None);
    if let Some(cover) = job.cover {
        push_input(&mut arguments, cover, None);
    }
    push(&mut arguments, &["-map", "0:a:0"]);
    if job.cover.is_some() {
        push(
            &mut arguments,
            &[
                "-map",
                "1:v:0",
                "-c:v",
                "copy",
                "-disposition:v:0",
                "attached_pic",
                "-metadata:s:v",
                "title=Album cover",
                "-metadata:s:v",
                "comment=Cover (front)",
            ],
        );
    }
    let filters = audio_filters(
        job.trim,
        job.loudness.map(LoudnessMeasurement::apply_filter),
    );
    if !filters.is_empty() {
        push(&mut arguments, &["-af", &filters]);
    }
    let bitrate = format!("{}k", job.bitrate.kbps());
    push(
        &mut arguments,
        &[
            "-c:a",
            "libmp3lame",
            "-b:a",
            &bitrate,
            "-ar",
            MP3_SAMPLE_RATE,
            "-id3v2_version",
            "4",
            "-write_id3v1",
            "0",
        ],
    );
    if let Some(tags) = &job.tags {
        push_tags(&mut arguments, tags);
    }
    push(&mut arguments, &["-f", "mp3"]);
    arguments.push(job.output.as_os_str().to_owned());
    arguments
}

/// First loudness pass: measures the (trimmed) audio, writes nothing.
pub fn loudness_measure_arguments(audio: &Path, trim: Option<Bounds>) -> Vec<OsString> {
    let mut arguments = base_arguments();
    // The measurement is printed at the info level.
    arguments[4] = "info".into();
    push_input(&mut arguments, audio, None);
    let measure = format!("loudnorm={LOUDNESS_TARGET}:print_format=json");
    push(
        &mut arguments,
        &[
            "-map",
            "0:a:0",
            "-af",
            &audio_filters(trim, Some(measure)),
            "-f",
            "null",
            "-",
        ],
    );
    arguments
}

/// `atrim` cuts decoded audio at exact samples (spec §6.1, mp3).
fn audio_filters(trim: Option<Bounds>, loudness: Option<String>) -> String {
    let mut filters: Vec<String> = Vec::with_capacity(2);
    if let Some(bounds) = trim {
        let end = bounds
            .end_s
            .map(|end| format!(":end={}", seconds(end)))
            .unwrap_or_default();
        filters.push(format!(
            "atrim=start={}{end},asetpts=PTS-STARTPTS",
            seconds(bounds.start_s)
        ));
    }
    filters.extend(loudness);
    filters.join(",")
}

/// The thumbnail as a JPEG cover image.
pub fn cover_arguments(source: &Path, output: &Path) -> Vec<OsString> {
    let mut arguments = base_arguments();
    push_input(&mut arguments, source, None);
    push(
        &mut arguments,
        &[
            "-frames:v",
            "1",
            "-c:v",
            "mjpeg",
            "-q:v",
            "2",
            "-f",
            "image2",
        ],
    );
    arguments.push(output.as_os_str().to_owned());
    arguments
}

/// ffprobe listing of the video stream's packets with their key flags.
/// ffprobe arguments that print the first video stream's codec name.
pub fn video_codec_probe_arguments(video: &Path) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = [
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=codec_name",
        "-of",
        "csv=p=0",
    ]
    .map(OsString::from)
    .to_vec();
    arguments.push(video.as_os_str().to_owned());
    arguments
}

pub fn keyframe_probe_arguments(video: &Path) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = [
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "packet=pts_time,flags",
        "-of",
        "csv=p=0",
    ]
    .map(OsString::from)
    .to_vec();
    arguments.push(video.as_os_str().to_owned());
    arguments
}

/// Key-frame times from [`keyframe_probe_arguments`] output, sorted.
pub fn parse_keyframes(listing: &str) -> Vec<f64> {
    let mut times: Vec<f64> = listing
        .lines()
        .filter_map(|line| {
            let (time, flags) = line.split_once(',')?;
            flags
                .starts_with('K')
                .then(|| time.trim().parse::<f64>().ok())
                .flatten()
        })
        .filter(|time| time.is_finite())
        .collect();
    times.sort_by(f64::total_cmp);
    times
}

/// MP4 trim bounds moved to key frames (spec §6.1): the start back to the
/// nearest key frame at or before it, the end forward to the nearest one at
/// or after it, or to the end of the item.
pub fn keyframe_bounds(keyframes: &[f64], requested: Bounds, duration_s: f64) -> Bounds {
    let start_s = keyframes
        .iter()
        .copied()
        .rfind(|time| *time <= requested.start_s)
        .unwrap_or(0.0);
    let end_s = requested
        .end_s
        .filter(|end| *end < duration_s)
        .and_then(|end| keyframes.iter().copied().find(|time| *time >= end))
        .filter(|end| *end < duration_s);
    Bounds { start_s, end_s }
}

/// Values the first loudness pass reports, fed into the second.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LoudnessMeasurement {
    input_i: String,
    input_tp: String,
    input_lra: String,
    input_thresh: String,
    target_offset: String,
}

impl LoudnessMeasurement {
    /// Parses the JSON block loudnorm prints at the end of its output.
    pub fn parse(stderr: &str) -> Option<Self> {
        let start = stderr.rfind('{')?;
        let end = start + stderr[start..].find('}')?;
        serde_json::from_str(&stderr[start..=end]).ok()
    }

    /// Silence measures as `-inf` and has nothing to normalise.
    pub fn is_silent(&self) -> bool {
        self.input_i
            .trim()
            .parse::<f64>()
            .map_or(true, |loudness| !loudness.is_finite() || loudness < -70.0)
    }

    fn apply_filter(&self) -> String {
        format!(
            "loudnorm={LOUDNESS_TARGET}:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true",
            self.input_i, self.input_tp, self.input_lra, self.input_thresh, self.target_offset
        )
    }
}

/// Runs ffmpeg and ffprobe for one item.
#[derive(Clone, Copy)]
pub struct Ffmpeg<'a> {
    pub ffmpeg: &'a Path,
    pub ffprobe: &'a Path,
    pub read_env: EnvReader,
    pub cancel: &'a CancelFlag,
}

impl Ffmpeg<'_> {
    /// Runs ffmpeg; returns its stderr text. `on_line` sees every line.
    pub fn run(
        &self,
        arguments: &[OsString],
        on_line: &mut dyn FnMut(&str),
    ) -> Result<String, ItemFailure> {
        self.run_program(self.ffmpeg, arguments, on_line)
            .map(|(_, stderr)| stderr)
    }

    /// Runs ffprobe; returns its stdout text.
    pub fn probe(&self, arguments: &[OsString]) -> Result<String, ItemFailure> {
        self.run_program(self.ffprobe, arguments, &mut |_| {})
            .map(|(stdout, _)| stdout)
    }

    fn run_program(
        &self,
        program: &Path,
        arguments: &[OsString],
        on_line: &mut dyn FnMut(&str),
    ) -> Result<(String, String), ItemFailure> {
        let mut command = isolated_command(program, self.read_env);
        command.args(arguments);
        let mut stdout = String::new();
        let mut stderr = String::new();
        let finished = run_streaming(command, self.cancel, &mut |stream, line| {
            let text = match stream {
                OutputStream::Stdout => &mut stdout,
                OutputStream::Stderr => &mut stderr,
            };
            text.push_str(line);
            text.push('\n');
            on_line(line);
        })
        .map_err(|error| match error {
            StreamingError::Cancelled => ItemFailure::new(FailureCode::Cancelled, "cancelled"),
            StreamingError::Spawn(error) => ItemFailure::new(
                FailureCode::EngineError,
                format!("cannot start {}: {error}", program_name(program)),
            ),
        })?;
        if finished.success {
            return Ok((stdout, stderr));
        }
        let code = if finished.error_line.contains("No space left on device") {
            FailureCode::DiskFull
        } else {
            FailureCode::ProcessingError
        };
        Err(ItemFailure::new(
            code,
            format!("{} failed: {}", program_name(program), finished.error_line),
        ))
    }
}

fn program_name(program: &Path) -> &str {
    program
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("engine")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn text(arguments: &[OsString]) -> String {
        arguments
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    }

    const TAGS: Tags<'static> = Tags {
        title: "Morning light",
        artist: Some("Ana"),
        album: Some("Sets"),
        track: Some((7, 24)),
        date: Some("2026-11-30"),
        comment: "https://v.example/1",
    };

    #[test]
    fn mp4_merge_copies_video_converts_audio_and_embeds_everything() {
        let subtitles = vec![
            ("en".to_owned(), PathBuf::from("/w/subs.en.srt")),
            ("pt-BR".to_owned(), PathBuf::from("/w/subs.pt-BR.srt")),
        ];
        let job = Mp4Job {
            video: Path::new("/w/137.mp4"),
            audio: Some(Path::new("/w/251.webm")),
            audio_in_video: false,
            video_handling: VideoHandling::Copy,
            audio_to_aac: true,
            trim: Some(Bounds {
                start_s: 10.0,
                end_s: Some(20.5),
            }),
            subtitles: &subtitles,
            cover: Some(Path::new("/w/cover.jpg")),
            tags: Some(TAGS),
            output: Path::new("/w/output.mp4"),
        };
        assert_eq!(
            text(&mp4_arguments(&job)),
            "-hide_banner -nostdin -nostats -loglevel error -y \
             -ss 10.000 -to 20.500 -i /w/137.mp4 -ss 10.000 -to 20.500 -i /w/251.webm \
             -ss 10.000 -to 20.500 -i /w/subs.en.srt -ss 10.000 -to 20.500 -i /w/subs.pt-BR.srt \
             -i /w/cover.jpg \
             -map 0:v:0 -map 1:a:0 -map 2:s:0 -map 3:s:0 -map 4:v:0 -disposition:v:1 attached_pic \
             -c:v copy -c:a aac -b:a 192k -c:s mov_text \
             -metadata:s:s:0 language=en -metadata:s:s:0 handler_name=en \
             -metadata:s:s:1 language=pt-BR -metadata:s:s:1 handler_name=pt-BR \
             -metadata title=Morning light -metadata artist=Ana -metadata album=Sets \
             -metadata track=7/24 -metadata date=2026-11-30 -metadata comment=https://v.example/1 \
             -movflags +faststart -f mp4 /w/output.mp4"
        );
    }

    #[test]
    fn video_handling_follows_the_downloaded_codec() {
        assert_eq!(VideoHandling::for_codec("h264\n"), VideoHandling::Copy);
        assert_eq!(VideoHandling::for_codec("hevc"), VideoHandling::CopyAsHvc1);
        for codec in ["vp9", "av1", "", "mpeg4"] {
            assert_eq!(
                VideoHandling::for_codec(codec),
                VideoHandling::ConvertToH264
            );
        }
    }

    #[test]
    fn mp4_converts_vp9_to_h264_and_keeps_the_cover_as_is() {
        let job = Mp4Job {
            video: Path::new("/w/v.mp4"),
            audio: Some(Path::new("/w/a.m4a")),
            audio_in_video: false,
            video_handling: VideoHandling::ConvertToH264,
            audio_to_aac: false,
            trim: None,
            subtitles: &[],
            cover: Some(Path::new("/w/cover.jpg")),
            tags: None,
            output: Path::new("/w/o.mp4"),
        };
        let arguments = text(&mp4_arguments(&job));
        assert!(
            arguments.contains(
                "-map 0:v:0 -map 1:a:0 -map 2:v:0 -disposition:v:1 attached_pic \
                 -c:v:0 libx264 -preset veryfast -crf 20 -pix_fmt:v:0 yuv420p -c:v:1 copy -c:a copy"
            ),
            "{arguments}"
        );
        let hevc = Mp4Job {
            video_handling: VideoHandling::CopyAsHvc1,
            cover: None,
            ..job
        };
        let arguments = text(&mp4_arguments(&hevc));
        assert!(
            arguments.contains("-c:v copy -tag:v:0 hvc1 -c:a copy"),
            "{arguments}"
        );
    }

    #[test]
    fn video_codec_probe_reads_the_first_video_stream() {
        assert_eq!(
            text(&video_codec_probe_arguments(Path::new("/w/v.mp4"))),
            "-v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 /w/v.mp4"
        );
    }

    #[test]
    fn mp4_with_audio_inside_the_video_or_silent() {
        let combined = Mp4Job {
            video: Path::new("/w/c.mp4"),
            audio: None,
            audio_in_video: true,
            video_handling: VideoHandling::Copy,
            audio_to_aac: false,
            trim: None,
            subtitles: &[],
            cover: None,
            tags: None,
            output: Path::new("/w/o.mp4"),
        };
        let arguments = text(&mp4_arguments(&combined));
        assert!(arguments.contains("-map 0:v:0 -map 0:a:0 -c:v copy -c:a copy -movflags"));
        let silent = Mp4Job {
            audio_in_video: false,
            ..combined
        };
        let arguments = text(&mp4_arguments(&silent));
        assert!(
            arguments.contains("-map 0:v:0 -c:v copy -movflags"),
            "{arguments}"
        );
    }

    #[test]
    fn mp3_trims_normalises_and_encodes_once() {
        let measured = LoudnessMeasurement {
            input_i: "-20.1".into(),
            input_tp: "-3.2".into(),
            input_lra: "6.0".into(),
            input_thresh: "-30.4".into(),
            target_offset: "0.3".into(),
        };
        let job = Mp3Job {
            audio: Path::new("/w/251.webm"),
            bitrate: "192".parse().unwrap(),
            trim: Some(Bounds {
                start_s: 137.0,
                end_s: None,
            }),
            loudness: Some(&measured),
            cover: Some(Path::new("/w/cover.jpg")),
            tags: Some(Tags {
                album: None,
                track: None,
                ..TAGS
            }),
            output: Path::new("/w/output.mp3"),
        };
        assert_eq!(
            text(&mp3_arguments(&job)),
            "-hide_banner -nostdin -nostats -loglevel error -y -i /w/251.webm -i /w/cover.jpg \
             -map 0:a:0 -map 1:v:0 -c:v copy -disposition:v:0 attached_pic \
             -metadata:s:v title=Album cover -metadata:s:v comment=Cover (front) \
             -af atrim=start=137.000,asetpts=PTS-STARTPTS,loudnorm=I=-14:TP=-1:LRA=11:measured_I=-20.1:measured_TP=-3.2:measured_LRA=6.0:measured_thresh=-30.4:offset=0.3:linear=true \
             -c:a libmp3lame -b:a 192k -ar 48000 -id3v2_version 4 -write_id3v1 0 \
             -metadata title=Morning light -metadata artist=Ana -metadata date=2026-11-30 \
             -metadata comment=https://v.example/1 -f mp3 /w/output.mp3"
        );
    }

    #[test]
    fn loudness_measure_pass_prints_json_and_writes_nothing() {
        let arguments = text(&loudness_measure_arguments(
            Path::new("/w/a.m4a"),
            Some(Bounds {
                start_s: 0.0,
                end_s: Some(30.0),
            }),
        ));
        assert!(arguments.contains("-loglevel info"));
        assert!(arguments.ends_with(
            "-af atrim=start=0.000:end=30.000,asetpts=PTS-STARTPTS,loudnorm=I=-14:TP=-1:LRA=11:print_format=json -f null -"
        ));
    }

    #[test]
    fn loudness_json_is_read_from_the_end_of_stderr() {
        let stderr = "[Parsed_loudnorm_0 @ 0x1] \n{\n\t\"input_i\" : \"-23.54\",\n\t\"input_tp\" : \"-7.10\",\n\t\"input_lra\" : \"4.10\",\n\t\"input_thresh\" : \"-33.79\",\n\t\"output_i\" : \"-14.1\",\n\t\"normalization_type\" : \"dynamic\",\n\t\"target_offset\" : \"0.12\"\n}\n";
        let measured = LoudnessMeasurement::parse(stderr).unwrap();
        assert_eq!(measured.input_i, "-23.54");
        assert!(!measured.is_silent());
        let silent = LoudnessMeasurement {
            input_i: "-inf".into(),
            ..measured
        };
        assert!(silent.is_silent());
        assert!(LoudnessMeasurement::parse("no json").is_none());
    }

    #[test]
    fn keyframe_listing_keeps_only_key_packets() {
        let listing = "0.000000,K__\n0.033367,___\n4.004000,K__\n8.008000,K_\nN/A,K__\n";
        assert_eq!(parse_keyframes(listing), [0.0, 4.004, 8.008]);
    }

    #[test]
    fn trim_bounds_move_outward_to_key_frames() {
        let keyframes = [0.0, 4.0, 8.0, 12.0];
        let bounds = |start_s, end_s| keyframe_bounds(&keyframes, Bounds { start_s, end_s }, 14.0);
        assert_eq!(
            bounds(5.0, Some(9.0)),
            Bounds {
                start_s: 4.0,
                end_s: Some(12.0)
            }
        );
        assert_eq!(
            bounds(8.0, Some(12.0)),
            Bounds {
                start_s: 8.0,
                end_s: Some(12.0)
            }
        );
        // No key frame after the end: to the end of the item.
        assert_eq!(
            bounds(0.0, Some(13.0)),
            Bounds {
                start_s: 0.0,
                end_s: None
            }
        );
        assert_eq!(
            bounds(3.0, None),
            Bounds {
                start_s: 0.0,
                end_s: None
            }
        );
    }

    #[test]
    fn cover_and_probe_arguments() {
        assert!(
            text(&cover_arguments(
                Path::new("/w/t.webp"),
                Path::new("/w/cover.jpg")
            ))
            .ends_with("-i /w/t.webp -frames:v 1 -c:v mjpeg -q:v 2 -f image2 /w/cover.jpg")
        );
        assert!(
            text(&keyframe_probe_arguments(Path::new("/w/v.mp4"))).ends_with("csv=p=0 /w/v.mp4")
        );
    }
}

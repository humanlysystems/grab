//! One item through phase 6: transfer, cover image, processing and
//! installation at its final path.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::cancel::CancelFlag;
use crate::events::{ConvertStep, Event, EventSink, ItemId, TrimReport};
use crate::extract::{
    Extractor, TransferObserver, TransferProgress, TransferRequest, TransferredFiles,
};
use crate::format::Format;
use crate::media::{FailureCode, ItemFailure};
use crate::paths::{install, write_failure};
use crate::process::{
    Bounds, Ffmpeg, LoudnessMeasurement, Mp3Job, Mp4Job, Tags, cover_arguments, keyframe_bounds,
    keyframe_probe_arguments, loudness_measure_arguments, mp3_arguments, mp4_arguments,
    parse_keyframes,
};
use crate::resolve::ResolvedItem;
use crate::select::{SubtitlePlan, largest_thumbnail};
use crate::settings::Settings;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const THUMBNAIL_LIMIT_BYTES: u64 = 32 * 1024 * 1024;
const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(60);

/// Everything planned for one item before its work starts.
#[derive(Debug, Clone)]
pub struct ItemJob {
    pub id: ItemId,
    pub item: ResolvedItem,
    pub video_stream: Option<String>,
    /// A separate audio stream; `None` means the video stream's own audio
    /// (`audio_in_video`) or silence.
    pub audio_stream: Option<String>,
    pub audio_in_video: bool,
    pub audio_to_aac: bool,
    pub download_bytes: Option<u64>,
    /// Requested bounds, already clamped to the item's duration.
    pub trim: Option<Bounds>,
    pub subtitles: SubtitlePlan,
    pub final_path: PathBuf,
    pub work_key: String,
}

impl ItemJob {
    fn stream_ids(&self) -> Vec<&str> {
        [&self.video_stream, &self.audio_stream]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect()
    }
}

/// Shared by every worker of a run.
pub struct ItemContext<'a> {
    pub extractor: &'a dyn Extractor,
    pub ffmpeg: Ffmpeg<'a>,
    pub settings: &'a Settings,
    pub work_root: &'a Path,
    pub rate_limit: Option<u64>,
    pub sink: &'a dyn EventSink,
    pub cancel: &'a CancelFlag,
}

/// How an item ended, for the summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemOutcome {
    Done { bytes: u64 },
    Failed(FailureCode),
}

/// Runs one item and reports its terminal event.
pub fn run_item(context: &ItemContext<'_>, job: &ItemJob) -> ItemOutcome {
    context.sink.emit(&Event::Started { item: job.id });
    match work(context, job) {
        Ok((bytes, trim)) => {
            context.sink.emit(&Event::Done {
                item: job.id,
                path: &job.final_path,
                bytes,
                trim,
            });
            ItemOutcome::Done { bytes }
        }
        Err(failure) => {
            context.sink.emit(&Event::Failed {
                item: Some(job.id),
                url: Some(&job.item.info.url),
                failure: &failure,
                path: None,
            });
            ItemOutcome::Failed(failure.code)
        }
    }
}

fn work(
    context: &ItemContext<'_>,
    job: &ItemJob,
) -> Result<(u64, Option<TrimReport>), ItemFailure> {
    let work_dir = context.work_root.join(&job.work_key);
    fs::create_dir_all(&work_dir).map_err(|error| write_failure(&error, &work_dir))?;
    let files = transfer(context, job, &work_dir)?;
    check_cancel(context.cancel)?;
    let cover = if context.settings.thumbnail {
        cover_image(context, job, &work_dir)
    } else {
        None
    };
    check_cancel(context.cancel)?;
    let output = work_dir.join(format!("output.{}", context.settings.format.extension()));
    let trim = match context.settings.format {
        Format::Mp4 => make_mp4(context, job, &files, cover.as_deref(), &output)?,
        Format::Mp3 => make_mp3(context, job, &files, cover.as_deref(), &output)?,
    };
    check_cancel(context.cancel)?;
    install(&output, &job.final_path)?;
    let bytes = fs::metadata(&job.final_path).map_or(0, |metadata| metadata.len());
    // The work directory only holds inputs now; a leftover is cleaned up
    // by the next run's age check.
    let _ = fs::remove_dir_all(&work_dir);
    Ok((bytes, trim))
}

fn check_cancel(cancel: &CancelFlag) -> Result<(), ItemFailure> {
    if cancel.is_cancelled() {
        Err(ItemFailure::new(FailureCode::Cancelled, "cancelled"))
    } else {
        Ok(())
    }
}

fn transfer(
    context: &ItemContext<'_>,
    job: &ItemJob,
    work_dir: &Path,
) -> Result<TransferredFiles, ItemFailure> {
    let stream_ids = job.stream_ids();
    let languages: Vec<&str> = job
        .subtitles
        .tracks
        .iter()
        .map(|(_, site_language)| site_language.as_str())
        .collect();
    let request = TransferRequest {
        page_url: &job.item.info.url,
        stream_ids: &stream_ids,
        work_dir,
        rate_limit: context.rate_limit,
        retries: context.settings.retries,
        subtitle_languages: &languages,
        automatic_subtitles: job.subtitles.automatic,
        expected_bytes: job.download_bytes,
    };
    let mut observer = EventObserver {
        id: job.id,
        sink: context.sink,
        last_progress: None,
    };
    context
        .extractor
        .transfer(&request, &mut observer, context.cancel)
}

/// Forwards transfer progress as events, at most four times a second.
struct EventObserver<'a> {
    id: ItemId,
    sink: &'a dyn EventSink,
    last_progress: Option<Instant>,
}

impl TransferObserver for EventObserver<'_> {
    fn progress(&mut self, progress: TransferProgress) {
        let finished = progress.total_bytes == Some(progress.bytes);
        let due = self
            .last_progress
            .is_none_or(|last| last.elapsed() >= PROGRESS_INTERVAL);
        if due || finished {
            self.last_progress = Some(Instant::now());
            self.sink.emit(&Event::Progress {
                item: self.id,
                progress,
            });
        }
    }

    fn engine_line(&mut self, line: &str) {
        self.sink.emit(&Event::EngineLine {
            item: Some(self.id),
            line,
        });
    }
}

fn warn(context: &ItemContext<'_>, id: ItemId, message: &str) {
    context.sink.emit(&Event::Warning {
        item: Some(id),
        message,
    });
}

fn converting(context: &ItemContext<'_>, id: ItemId, step: ConvertStep) {
    context.sink.emit(&Event::Converting {
        item: id,
        step,
        percent: None,
    });
}

fn engine_lines<'a>(context: &'a ItemContext<'a>, id: ItemId) -> impl FnMut(&str) + 'a {
    move |line| {
        context.sink.emit(&Event::EngineLine {
            item: Some(id),
            line,
        });
    }
}

/// Spec §6.3: a missing or broken cover is a warning, never a failure.
fn cover_image(context: &ItemContext<'_>, job: &ItemJob, work_dir: &Path) -> Option<PathBuf> {
    let Some(thumbnail) = largest_thumbnail(&job.item.info.thumbnails) else {
        warn(context, job.id, "no cover image: the site offers none");
        return None;
    };
    let source = work_dir.join("thumbnail.source");
    let cover = work_dir.join("cover.jpg");
    let result = fetch_bytes(&thumbnail.url)
        .and_then(|bytes| fs::write(&source, bytes).map_err(|error| error.to_string()))
        .and_then(|()| {
            context
                .ffmpeg
                .run(
                    &cover_arguments(&source, &cover),
                    &mut engine_lines(context, job.id),
                )
                .map(drop)
                .map_err(|failure| failure.message)
        });
    match result {
        Ok(()) => Some(cover),
        Err(reason) => {
            warn(context, job.id, &format!("no cover image: {reason}"));
            None
        }
    }
}

fn fetch_bytes(url: &str) -> Result<Vec<u8>, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(THUMBNAIL_TIMEOUT))
        .user_agent(concat!("grab/", env!("CARGO_PKG_VERSION")))
        // Proxy settings are out of scope for version 1 (spec §15).
        .proxy(None)
        .build();
    ureq::Agent::new_with_config(config)
        .get(url)
        .call()
        .map_err(|error| error.to_string())?
        .body_mut()
        .with_config()
        .limit(THUMBNAIL_LIMIT_BYTES)
        .read_to_vec()
        .map_err(|error| error.to_string())
}

fn tags<'a>(context: &ItemContext<'_>, job: &'a ItemJob) -> Option<Tags<'a>> {
    let info = &job.item.info;
    let place = job.item.collection.as_ref();
    context.settings.tags.then(|| Tags {
        title: &info.title,
        artist: info.uploader.as_deref(),
        album: place
            .map(|place| place.title.as_str())
            .filter(|title| !title.is_empty()),
        track: place.map(|place| (place.index, place.count)),
        date: info.upload_date.as_deref(),
        comment: &info.url,
    })
}

fn make_mp4(
    context: &ItemContext<'_>,
    job: &ItemJob,
    files: &TransferredFiles,
    cover: Option<&Path>,
    output: &Path,
) -> Result<Option<TrimReport>, ItemFailure> {
    let video = &files.streams[0];
    let audio = job.audio_stream.as_ref().and_then(|_| files.streams.get(1));
    let duration = job.item.info.duration_s.unwrap_or(0.0);
    let trim = match job.trim {
        Some(requested) => {
            converting(context, job.id, ConvertStep::Trim);
            let listing = context.ffmpeg.probe(&keyframe_probe_arguments(video))?;
            Some(keyframe_bounds(
                &parse_keyframes(&listing),
                requested,
                duration,
            ))
        }
        None => None,
    };
    for wanted in &job.subtitles.tracks {
        if !files
            .subtitles
            .iter()
            .any(|(language, _)| *language == wanted.1)
        {
            warn(
                context,
                job.id,
                &format!("subtitles for {} could not be fetched", wanted.0),
            );
        }
    }
    // Files arrive under the site's language key; they are tagged with the
    // requested tag, in the requested order.
    let subtitles: Vec<(String, PathBuf)> = job
        .subtitles
        .tracks
        .iter()
        .filter_map(|(tag, site_language)| {
            files
                .subtitles
                .iter()
                .find(|(language, _)| language == site_language)
                .map(|(_, path)| (tag.clone(), path.clone()))
        })
        .collect();
    converting(context, job.id, ConvertStep::Merge);
    if !subtitles.is_empty() {
        converting(context, job.id, ConvertStep::Subs);
    }
    let mp4 = Mp4Job {
        video,
        audio: audio.map(PathBuf::as_path),
        audio_in_video: job.audio_in_video,
        audio_to_aac: job.audio_to_aac,
        trim,
        subtitles: &subtitles,
        cover,
        tags: tags(context, job),
        output,
    };
    context
        .ffmpeg
        .run(&mp4_arguments(&mp4), &mut engine_lines(context, job.id))?;
    Ok(trim.map(|bounds| TrimReport {
        start_s: bounds.start_s,
        end_s: bounds.end_s.unwrap_or(duration),
    }))
}

fn make_mp3(
    context: &ItemContext<'_>,
    job: &ItemJob,
    files: &TransferredFiles,
    cover: Option<&Path>,
    output: &Path,
) -> Result<Option<TrimReport>, ItemFailure> {
    let audio = &files.streams[0];
    let loudness = if context.settings.normalize {
        converting(context, job.id, ConvertStep::Normalize);
        let stderr = context.ffmpeg.run(
            &loudness_measure_arguments(audio, job.trim),
            &mut engine_lines(context, job.id),
        )?;
        let measured = LoudnessMeasurement::parse(&stderr).ok_or_else(|| {
            ItemFailure::new(FailureCode::ProcessingError, "loudness measurement failed")
        })?;
        if measured.is_silent() {
            warn(
                context,
                job.id,
                "the audio is silent; loudness is left unchanged",
            );
            None
        } else {
            Some(measured)
        }
    } else {
        None
    };
    if job.trim.is_some() {
        converting(context, job.id, ConvertStep::Trim);
    }
    converting(context, job.id, ConvertStep::Mp3);
    let mp3 = Mp3Job {
        audio,
        bitrate: context.settings.bitrate,
        trim: job.trim,
        loudness: loudness.as_ref(),
        cover,
        tags: tags(context, job),
        output,
    };
    context
        .ffmpeg
        .run(&mp3_arguments(&mp3), &mut engine_lines(context, job.id))?;
    let duration = job.item.info.duration_s.unwrap_or(0.0);
    Ok(job.trim.map(|bounds| TrimReport {
        start_s: bounds.start_s,
        end_s: bounds.end_s.unwrap_or(duration),
    }))
}

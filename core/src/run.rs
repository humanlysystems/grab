//! Phases 5 and 6 (spec §3.5): the item-count check for `--trim`, then
//! planning every item in queue order and working through them with
//! `--jobs` workers.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::cancel::CancelFlag;
use crate::datalock::{DataLock, RunMarker};
use crate::engine::check::Engine;
use crate::events::{Event, EventSink, ItemId, ResolvedEvent, SkipReason, Summary};
use crate::exit::ExitStatus;
use crate::extract::Extractor;
use crate::extract::ytdlp::EnvReader;
use crate::format::{Format, VideoQuality};
use crate::library::Library;
use crate::media::{FailureCode, ItemFailure};
use crate::paths::{Occupant, choose_path, occupant_on_disk};
use crate::pipeline::WORK_USED_MARKER;
use crate::pipeline::{ItemContext, ItemJob, ItemOutcome, run_item};
use crate::process::{Bounds, Ffmpeg};
use crate::recipe::{OutputRecipe, work_key};
use crate::reserve::Reservations;
use crate::resolve::{QueueItem, QueueState, ResolvedItem};
use crate::select::{Selection, plan_subtitles, select_mp3, select_mp4};
use crate::settings::Settings;
use crate::template::{CollectionPosition, TemplateValues};
use crate::trim::TrimSpec;

const WORK_DIR_NAME: &str = "work";
const WORK_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub struct RunOptions<'a> {
    pub settings: &'a Settings,
    pub trim: Option<&'a TrimSpec>,
    pub dry_run: bool,
    pub data_dir: &'a Path,
    pub engine: &'a Engine,
    pub read_env: EnvReader,
    pub cancel: &'a CancelFlag,
    /// When resolution began: the summary's elapsed time covers the whole
    /// run, not only phase 6.
    pub started: Instant,
}

/// Phase 5 (spec §6.1): `--trim` needs exactly one item. Duplicates do not
/// count; items that failed to resolve are not items to trim.
pub fn check_trim_count(queue: &[QueueItem], trim: Option<&TrimSpec>) -> Result<(), String> {
    if trim.is_none() {
        return Ok(());
    }
    let count = queue
        .iter()
        .filter(|item| matches!(item.state, QueueState::Ready(_)))
        .count();
    if count == 1 {
        Ok(())
    } else {
        Err(format!("--trim needs exactly one item; got {count}"))
    }
}

/// Phase 6. Every item gets exactly one terminal event, then the summary.
pub fn execute(
    extractor: &dyn Extractor,
    queue: Vec<QueueItem>,
    options: &RunOptions<'_>,
    sink: &dyn EventSink,
) -> Summary {
    let mut tally = Tally::default();
    let shared = SharedState::open(options, sink);
    let library = load_library(options, sink);
    let recipe = OutputRecipe::new(options.settings, options.trim);
    let jobs = {
        // Planning and reserving happen under one lock, so two runs never
        // pick the same free path.
        let _lock = shared.lock(options.data_dir);
        let mut reservations = Reservations::load(options.data_dir);
        let held_elsewhere = reservations.held_by_others(shared.run_id());
        let planning = Planning {
            options,
            recipe: &recipe,
            output_dir: &output_root(options.settings),
            library: library.as_ref(),
            held_elsewhere: &held_elsewhere,
        };
        let jobs = planning.plan_queue(queue, sink, &mut tally);
        if let Some(marker) = &shared.marker {
            reservations.add(marker.id(), jobs.iter().map(|job| job.final_path.clone()));
            save_reservations(&reservations, options.data_dir, sink);
        }
        jobs
    };
    if !options.dry_run {
        work_through(extractor, &jobs, options, &recipe, sink, &mut tally);
        shared.release(options.data_dir, sink);
    }
    let summary = Summary {
        elapsed_s: options.started.elapsed().as_secs_f64(),
        ..tally.summary
    };
    sink.emit(&Event::Summary(summary));
    summary
}

fn output_root(settings: &Settings) -> PathBuf {
    std::path::absolute(settings.output_dir())
        .unwrap_or_else(|_| settings.output_dir().to_path_buf())
}

fn run_warning(sink: &dyn EventSink, message: &str) {
    sink.emit(&Event::Warning {
        item: None,
        message,
    });
}

/// `None` turns library skipping off: by flag, or because the index cannot
/// be read (a warning; finished items then fail to record).
fn load_library(options: &RunOptions<'_>, sink: &dyn EventSink) -> Option<Library> {
    if !options.settings.skip_existing {
        return None;
    }
    match Library::load(options.data_dir) {
        Ok(library) => Some(library),
        Err(error) => {
            run_warning(
                sink,
                &format!("{error}; nothing is skipped as already downloaded"),
            );
            None
        }
    }
}

fn save_reservations(reservations: &Reservations, data_dir: &Path, sink: &dyn EventSink) {
    if let Err(error) = reservations.save(data_dir) {
        run_warning(
            sink,
            &format!("cannot reserve paths for other runs to see: {error}"),
        );
    }
}

/// The run's presence in the data directory. A dry run writes nothing, so
/// it has no marker and takes no lock (spec §8.3).
struct SharedState {
    marker: Option<RunMarker>,
}

impl SharedState {
    fn open(options: &RunOptions<'_>, sink: &dyn EventSink) -> Self {
        if options.dry_run {
            return Self { marker: None };
        }
        remove_old_work(&options.data_dir.join(WORK_DIR_NAME));
        match RunMarker::create(options.data_dir) {
            Ok(marker) => Self {
                marker: Some(marker),
            },
            Err(error) => {
                run_warning(sink, &format!("cannot coordinate with other runs: {error}"));
                Self { marker: None }
            }
        }
    }

    fn run_id(&self) -> &str {
        self.marker.as_ref().map_or("", RunMarker::id)
    }

    /// Without a marker there is nothing shared to protect.
    fn lock(&self, data_dir: &Path) -> Option<DataLock> {
        self.marker
            .as_ref()
            .and_then(|_| DataLock::acquire(data_dir).ok())
    }

    fn release(&self, data_dir: &Path, sink: &dyn EventSink) {
        let Some(marker) = &self.marker else { return };
        let _lock = self.lock(data_dir);
        let mut reservations = Reservations::load(data_dir);
        reservations.release_run(marker.id());
        save_reservations(&reservations, data_dir, sink);
    }
}

/// Work folders not used for 7 days are deleted (spec §8.6). A folder's
/// last use is the time of its marker file, else of the folder itself.
fn remove_old_work(work_root: &Path) {
    let Ok(folders) = fs::read_dir(work_root) else {
        return;
    };
    let now = SystemTime::now();
    for folder in folders.flatten() {
        let path = folder.path();
        let last_used = fs::metadata(path.join(WORK_USED_MARKER))
            .or_else(|_| fs::metadata(&path))
            .and_then(|metadata| metadata.modified());
        let unused_for = last_used
            .ok()
            .and_then(|time| now.duration_since(time).ok());
        if unused_for.is_some_and(|age| age > WORK_MAX_AGE) {
            // Best effort: a folder that cannot be removed is tried again next run.
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// Exit status of phase 6 (spec §12).
pub fn exit_status(summary: &Summary, cancel: &CancelFlag) -> ExitStatus {
    if cancel.is_cancelled() {
        ExitStatus::Interrupted
    } else if summary.failed > 0 {
        ExitStatus::ItemsFailed
    } else {
        ExitStatus::Success
    }
}

#[derive(Default)]
struct Tally {
    summary: Summary,
}

impl Tally {
    fn record(&mut self, outcome: ItemOutcome) {
        match outcome {
            ItemOutcome::Done { bytes } => {
                self.summary.done += 1;
                self.summary.bytes += bytes;
            }
            ItemOutcome::Failed(FailureCode::Cancelled) => self.summary.cancelled += 1,
            ItemOutcome::Failed(_) => self.summary.failed += 1,
        }
    }
}

fn skip(sink: &dyn EventSink, tally: &mut Tally, id: ItemId, reason: SkipReason) {
    sink.emit(&Event::Skipped { item: id, reason });
    tally.summary.skipped += 1;
}

fn fail(
    sink: &dyn EventSink,
    tally: &mut Tally,
    id: ItemId,
    url: Option<&str>,
    failure: &ItemFailure,
) {
    sink.emit(&Event::Failed {
        item: Some(id),
        url,
        failure,
        path: None,
    });
    tally.record(ItemOutcome::Failed(failure.code));
}

fn requested_quality(settings: &Settings) -> String {
    match (settings.format, settings.quality) {
        (Format::Mp3, _) => format!("{}k", settings.bitrate.kbps()),
        (Format::Mp4, VideoQuality::Best) => "best".to_owned(),
        (Format::Mp4, VideoQuality::MaxShortSide(pixels)) => format!("{pixels}p"),
    }
}

fn select<'a>(settings: &Settings, item: &'a ResolvedItem) -> Result<Selection<'a>, ItemFailure> {
    match settings.format {
        Format::Mp4 => select_mp4(&item.info.streams, settings.quality),
        Format::Mp3 => select_mp3(&item.info.streams, settings.bitrate),
    }
}

fn resolved_event<'a>(
    id: ItemId,
    item: &'a ResolvedItem,
    settings: &Settings,
    quality: &'a str,
    est_bytes: Option<u64>,
    path: Option<&'a Path>,
) -> ResolvedEvent<'a> {
    let info = &item.info;
    ResolvedEvent {
        item: id,
        url: &info.url,
        platform: info
            .platform
            .as_ref()
            .map_or("Generic", |platform| platform.as_str()),
        id: &info.id,
        title: &info.title,
        uploader: info.uploader.as_deref(),
        duration_s: info.duration_s,
        collection: item.collection.as_ref().map(|place| place.as_ref()),
        format: settings.format,
        quality,
        est_bytes,
        path,
    }
}

struct Planning<'a> {
    options: &'a RunOptions<'a>,
    recipe: &'a OutputRecipe,
    output_dir: &'a Path,
    /// `None` when skipping is off.
    library: Option<&'a Library>,
    held_elsewhere: &'a HashSet<PathBuf>,
}

/// How planning ended for one item.
enum PlanResult {
    Job(Box<ItemJob>),
    InLibrary,
    Failed(String, ItemFailure),
}

impl Planning<'_> {
    /// Plans every item in queue order. Paths are planned one after
    /// another, so an earlier item's path counts as taken (spec §5.5).
    fn plan_queue(
        &self,
        queue: Vec<QueueItem>,
        sink: &dyn EventSink,
        tally: &mut Tally,
    ) -> Vec<ItemJob> {
        let settings = self.options.settings;
        let mut reserved: HashSet<PathBuf> = HashSet::new();
        let mut jobs = Vec::new();
        for QueueItem { id, url, state } in queue {
            match state {
                QueueState::Failed(failure) => fail(sink, tally, id, url.as_deref(), &failure),
                QueueState::Duplicate(item) => {
                    let quality = select(settings, &item).map_or_else(
                        |_| requested_quality(settings),
                        |selection| selection.quality_label,
                    );
                    sink.emit(&Event::Resolved(resolved_event(
                        id, &item, settings, &quality, None, None,
                    )));
                    skip(sink, tally, id, SkipReason::Duplicate);
                }
                QueueState::Ready(item) => match self.plan_item(id, *item, &mut reserved, sink) {
                    PlanResult::Job(_) if self.options.dry_run => tally.summary.planned += 1,
                    PlanResult::Job(job) => jobs.push(*job),
                    PlanResult::InLibrary => skip(sink, tally, id, SkipReason::InLibrary),
                    PlanResult::Failed(url, failure) => fail(sink, tally, id, Some(&url), &failure),
                },
            }
        }
        jobs
    }

    /// Selection, trim rules and the final path for one item. Emits the
    /// `resolved` event and any warnings.
    fn plan_item(
        &self,
        id: ItemId,
        item: ResolvedItem,
        reserved: &mut HashSet<PathBuf>,
        sink: &dyn EventSink,
    ) -> PlanResult {
        let settings = self.options.settings;
        let mut warnings: Vec<String> = Vec::new();
        let planned = self.plan_parts(&item, reserved, &mut warnings);
        let (quality, est_bytes, path) = match &planned {
            Ok(Planned::Parts(parts)) => (
                parts.quality.clone(),
                parts.est_bytes,
                Some(parts.final_path.as_path()),
            ),
            Ok(Planned::InLibrary { quality }) => (quality.clone(), None, None),
            Err(_) => (requested_quality(settings), None, None),
        };
        sink.emit(&Event::Resolved(resolved_event(
            id, &item, settings, &quality, est_bytes, path,
        )));
        for message in &warnings {
            sink.emit(&Event::Warning {
                item: Some(id),
                message,
            });
        }
        let parts = match planned {
            Ok(Planned::Parts(parts)) => *parts,
            Ok(Planned::InLibrary { .. }) => return PlanResult::InLibrary,
            // copy: the URL outlives the item for the failure event
            Err(failure) => return PlanResult::Failed(item.info.url.clone(), failure),
        };
        PlanResult::Job(Box::new(ItemJob {
            id,
            item,
            video_stream: parts.video_stream,
            audio_stream: parts.audio_stream,
            audio_in_video: parts.audio_in_video,
            audio_to_aac: parts.audio_to_aac,
            download_bytes: parts.download_bytes,
            trim: parts.trim,
            subtitles: parts.subtitles,
            final_path: parts.final_path,
            work_key: parts.work_key,
        }))
    }

    fn plan_parts(
        &self,
        item: &ResolvedItem,
        reserved: &mut HashSet<PathBuf>,
        warnings: &mut Vec<String>,
    ) -> Result<Planned, ItemFailure> {
        let settings = self.options.settings;
        let info = &item.info;
        let selection = select(settings, item)?;
        let platform = info.platform();
        // Library skip comes first: a skipped item gets no path (spec §5.5).
        if self
            .library
            .is_some_and(|library| library.contains(platform.as_str(), &info.id, self.recipe))
        {
            return Ok(Planned::InLibrary {
                quality: selection.quality_label,
            });
        }
        warnings.extend(selection.warnings.iter().cloned());
        let trim = self
            .options
            .trim
            .map(|trim| plan_trim(trim, info.duration_s, warnings))
            .transpose()?;
        let subtitles = if settings.format == Format::Mp4 {
            plan_subtitles(info, settings.subs.as_slice())
        } else {
            Default::default()
        };
        warnings.extend(subtitles.warnings.iter().cloned());
        let template = if item.collection.is_some() {
            &settings.collection_name
        } else {
            &settings.single_name
        };
        let values = TemplateValues {
            title: &info.title,
            uploader: info.uploader.as_deref(),
            id: &info.id,
            platform: platform.as_str(),
            upload_date: info.upload_date.as_deref(),
            collection_title: item.collection.as_ref().map(|place| place.title.as_str()),
            collection_position: item.collection.as_ref().map(|place| CollectionPosition {
                index: place.index,
                count: place.count,
            }),
            quality_label: &selection.quality_label,
            format: settings.format,
        };
        let rendered = template
            .render(&values)
            .map_err(|error| ItemFailure::new(FailureCode::InvalidName, error.to_string()))?;
        // Files go straight into the download directory: grab makes no per-site folders (spec §5.1).
        let final_path = choose_path(
            self.output_dir,
            &rendered,
            settings.overwrite,
            &mut |path| {
                if reserved.contains(path) || self.held_elsewhere.contains(path) {
                    Occupant::Reserved
                } else {
                    occupant_on_disk(path)
                }
            },
        )?;
        reserved.insert(final_path.clone());
        let stream_ids = selection.stream_ids();
        let video_stream = selection.video.map(|stream| stream.id.clone());
        let audio_stream = selection
            .audio
            .filter(|audio| Some(&audio.id) != video_stream.as_ref())
            .map(|audio| audio.id.clone());
        Ok(Planned::Parts(Box::new(PlannedParts {
            quality: selection.quality_label.clone(),
            est_bytes: estimated_output_bytes(settings, &selection, info.duration_s, trim),
            work_key: work_key(platform.as_str(), &info.id, &stream_ids, self.recipe),
            audio_in_video: selection
                .video
                .is_some_and(|video| selection.audio == Some(video)),
            audio_to_aac: selection.audio_needs_aac,
            download_bytes: selection.download_bytes,
            video_stream,
            audio_stream: if settings.format == Format::Mp3 {
                selection.audio.map(|audio| audio.id.clone())
            } else {
                audio_stream
            },
            trim,
            subtitles,
            final_path,
        })))
    }
}

enum Planned {
    InLibrary { quality: String },
    // Boxed: the plan is much larger than the library variant.
    Parts(Box<PlannedParts>),
}

struct PlannedParts {
    quality: String,
    est_bytes: Option<u64>,
    work_key: String,
    video_stream: Option<String>,
    audio_stream: Option<String>,
    audio_in_video: bool,
    audio_to_aac: bool,
    download_bytes: Option<u64>,
    trim: Option<Bounds>,
    subtitles: crate::select::SubtitlePlan,
    final_path: PathBuf,
}

/// Spec §6.1 item rules: a known duration is needed; a start at or after
/// the end fails; an end past the end is clamped with a warning.
fn plan_trim(
    trim: &TrimSpec,
    duration_s: Option<f64>,
    warnings: &mut Vec<String>,
) -> Result<Bounds, ItemFailure> {
    let duration = duration_s
        .filter(|duration| duration.is_finite())
        .ok_or_else(|| {
            ItemFailure::new(
                FailureCode::UnsupportedMedia,
                "--trim needs an item with a known duration",
            )
        })?;
    let to_seconds = |ms: u64| ms as f64 / 1000.0;
    let start_s = trim.start_ms().map_or(0.0, to_seconds);
    if start_s >= duration {
        return Err(ItemFailure::new(
            FailureCode::InvalidTrim,
            format!("trim start {start_s:.3}s is at or after the end ({duration:.3}s)"),
        ));
    }
    let end_s = trim.end_ms().map(to_seconds).and_then(|end| {
        if end > duration {
            warnings.push(format!(
                "trim end {end:.3}s is past the end; using {duration:.3}s"
            ));
            None
        } else {
            Some(end)
        }
    });
    Ok(Bounds { start_s, end_s })
}

/// Final file size estimate: the downloaded streams for mp4, the constant
/// bitrate times the duration for mp3.
fn estimated_output_bytes(
    settings: &Settings,
    selection: &Selection<'_>,
    duration_s: Option<f64>,
    trim: Option<Bounds>,
) -> Option<u64> {
    match settings.format {
        Format::Mp4 => selection.download_bytes,
        Format::Mp3 => {
            let duration = duration_s?;
            let kept = trim.map_or(duration, |bounds| {
                bounds.end_s.unwrap_or(duration) - bounds.start_s
            });
            Some((kept * f64::from(settings.bitrate.kbps()) * 1000.0 / 8.0) as u64)
        }
    }
}

/// Runs the planned jobs on `--jobs` workers. Once the run is cancelled,
/// no job starts and each one left gets its `cancelled` failure.
fn work_through(
    extractor: &dyn Extractor,
    jobs: &[ItemJob],
    options: &RunOptions<'_>,
    recipe: &OutputRecipe,
    sink: &dyn EventSink,
    tally: &mut Tally,
) {
    let work_root = options.data_dir.join(WORK_DIR_NAME);
    let output_root = output_root(options.settings);
    let context = ItemContext {
        extractor,
        ffmpeg: Ffmpeg {
            ffmpeg: &options.engine.ffmpeg,
            ffprobe: &options.engine.ffprobe,
            read_env: options.read_env,
            cancel: options.cancel,
        },
        settings: options.settings,
        work_root: &work_root,
        output_root: &output_root,
        data_dir: options.data_dir,
        recipe,
        rate_limit: options.settings.limit_rate.per_slot(options.settings.jobs),
        sink,
        cancel: options.cancel,
    };
    let next = AtomicUsize::new(0);
    let shared = Mutex::new(std::mem::take(tally));
    let workers = usize::from(options.settings.jobs.get()).min(jobs.len());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(job) = jobs.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let outcome = if options.cancel.is_cancelled() {
                        let failure = ItemFailure::new(FailureCode::Cancelled, "cancelled");
                        sink.emit(&Event::Failed {
                            item: Some(job.id),
                            url: Some(&job.item.info.url),
                            failure: &failure,
                            path: None,
                        });
                        ItemOutcome::Failed(FailureCode::Cancelled)
                    } else {
                        run_item(&context, job)
                    };
                    shared
                        .lock()
                        .expect("no worker panics while holding the lock")
                        .record(outcome);
                }
            });
        }
    });
    *tally = shared.into_inner().expect("workers have finished");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::ItemInfo;

    fn ready(id: ItemId) -> QueueItem {
        QueueItem {
            id,
            url: None,
            state: QueueState::Ready(Box::new(ResolvedItem {
                info: ItemInfo::default(),
                collection: None,
            })),
        }
    }

    #[test]
    fn trim_needs_exactly_one_item() {
        let trim: TrimSpec = "1-2".parse().unwrap();
        assert!(check_trim_count(&[ready(1)], Some(&trim)).is_ok());
        assert_eq!(
            check_trim_count(&[ready(1), ready(2)], Some(&trim)).unwrap_err(),
            "--trim needs exactly one item; got 2"
        );
        assert_eq!(
            check_trim_count(&[], Some(&trim)).unwrap_err(),
            "--trim needs exactly one item; got 0"
        );
        assert!(check_trim_count(&[], None).is_ok());
    }

    #[test]
    fn trim_rules_against_the_duration() {
        let mut warnings = Vec::new();
        let trim: TrimSpec = "10-90".parse().unwrap();
        assert_eq!(
            plan_trim(&trim, Some(60.0), &mut warnings).unwrap(),
            Bounds {
                start_s: 10.0,
                end_s: None
            }
        );
        assert_eq!(
            warnings,
            ["trim end 90.000s is past the end; using 60.000s"]
        );
        let late: TrimSpec = "60-".parse().unwrap();
        assert_eq!(
            plan_trim(&late, Some(60.0), &mut warnings)
                .unwrap_err()
                .code,
            FailureCode::InvalidTrim
        );
        assert_eq!(
            plan_trim(&trim, None, &mut warnings).unwrap_err().code,
            FailureCode::UnsupportedMedia
        );
    }
}

//! Commands the webview calls. Each one is a thin wrapper over `grabbr`;
//! blocking work (network, engine runs, file dialogs) runs off the main
//! thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use grabbr::cancel::CancelFlag;
use grabbr::config::{ConfigChange, ConfigSource, load_config, parse_config, write_values};
use grabbr::engine::EnginePart;
use grabbr::engine::check::inspect;
use grabbr::engine::github::GithubReleases;
use grabbr::engine::install::{UpdateOutcome, UpdateRequest, update_yt_dlp};
use grabbr::engine::locate::engine_dir;
use grabbr::engine::update::{YT_DLP_PUBLIC_KEY, current_asset_name};
use grabbr::events::{Event, ResolvedEvent};
use grabbr::extract::ytdlp::YtDlp;
use grabbr::format::{Format, VideoQuality};
use grabbr::library::{self, Library, LibraryEntry};
use grabbr::locations::Locations;
use grabbr::media::{Stream, VideoCodec};
use grabbr::resolve::{QueueItem, QueueState, ResolveOptions, SourceItem, resolve_sources};
use grabbr::select::select_mp4;
use grabbr::source::{LinkLine, parse_http_url, parse_link_text, split_comma_list};
use grabbr::template::{DEFAULT_COLLECTION_TEMPLATE, DEFAULT_SINGLE_TEMPLATE};
use grabbr::terms;
use serde::Serialize;
use serde_json::{Map, Value, json};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::jobs::{JobId, JobView, Queue};
use crate::options::GrabOptions;
use crate::prefs::Prefs;
use crate::runner::{EngineRunner, env_var};

pub struct AppState {
    pub locations: Locations,
    pub runner: Arc<EngineRunner>,
    pub queue: Arc<Queue>,
    pub prefs: Mutex<Prefs>,
    /// The items of the preview on screen, kept so Grab does not resolve
    /// them again.
    pub preview: Mutex<Vec<QueueItem>>,
}

type CommandResult<T> = Result<T, String>;

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Runs blocking work on the blocking pool.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> CommandResult<T> + Send + 'static,
) -> CommandResult<T> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(text)?
}

// ---------- start-up ----------

#[derive(Serialize)]
pub struct AppInfo {
    terms_needed: bool,
    reminder_every_launch: bool,
    video_dir: String,
    audio_dir: String,
    free_bytes: Option<u64>,
    total_bytes: Option<u64>,
    yt_dlp: Option<String>,
    prefs: Prefs,
    settings_error: Option<String>,
}

#[tauri::command]
pub async fn app_info(state: State<'_, AppState>) -> CommandResult<AppInfo> {
    let locations = state.locations.clone();
    let prefs = *state.prefs.lock().map_err(text)?;
    blocking(move || {
        let loaded = load_config(
            ConfigSource::Default(&locations.config_file),
            &locations.home,
        );
        let (values, settings_error) = match loaded {
            Ok(loaded) => (loaded.values, None),
            Err(error) => (Default::default(), Some(error.to_string())),
        };
        let video_dir = values
            .video_dir
            .clone()
            .unwrap_or_else(|| locations.default_video_dir.clone());
        let audio_dir = values
            .audio_dir
            .clone()
            .unwrap_or_else(|| locations.default_audio_dir.clone());
        let space = disk_space(&video_dir);
        let report = inspect(Some(&locations.data_dir), env_var);
        Ok(AppInfo {
            terms_needed: !terms::is_accepted(values.terms_accepted_version)
                || values.usage_reminder_every_launch,
            reminder_every_launch: values.usage_reminder_every_launch,
            video_dir: display_path(&video_dir, &locations.home),
            audio_dir: display_path(&audio_dir, &locations.home),
            free_bytes: space.map(|(free, _)| free),
            total_bytes: space.map(|(_, total)| total),
            yt_dlp: report
                .part(EnginePart::YtDlp)
                .version
                .as_ref()
                .ok()
                .map(ToString::to_string),
            prefs,
            settings_error,
        })
    })
    .await
}

/// `~/Movies/grab` style, as in the mocks.
fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Free and total bytes of the volume holding `path` (or its nearest
/// existing parent, since the folder is created on first download).
fn disk_space(path: &Path) -> Option<(u64, u64)> {
    let existing = path.ancestors().find(|ancestor| ancestor.exists())?;
    Some((
        fs4::available_space(existing).ok()?,
        fs4::total_space(existing).ok()?,
    ))
}

#[tauri::command]
pub async fn accept_terms(state: State<'_, AppState>, every_launch: bool) -> CommandResult<()> {
    let config_file = state.locations.config_file.clone();
    blocking(move || {
        terms::record_acceptance(&config_file).map_err(text)?;
        let change = (
            "usage_reminder_every_launch",
            Some(toml_edit::value(every_launch)),
        );
        write_values(&config_file, &[change], |_| Ok(())).map_err(text)
    })
    .await
}

#[tauri::command]
pub fn quit(app: AppHandle) {
    app.exit(0);
}

// ---------- settings ----------

/// Keys the Settings screen may write: spec §10.3 without the terms record,
/// which only the disclaimer writes.
const SETTING_KEYS: [&str; 18] = [
    "format",
    "quality",
    "bitrate",
    "video_dir",
    "audio_dir",
    "platform_dirs",
    "name",
    "collection_name",
    "thumbnail",
    "tags",
    "normalize",
    "subs",
    "skip_existing",
    "overwrite",
    "jobs",
    "limit_rate",
    "retries",
    "usage_reminder_every_launch",
];

fn setting_defaults(locations: &Locations) -> Map<String, Value> {
    let defaults = json!({
        "format": "mp4",
        "quality": "1080",
        "bitrate": 320,
        "video_dir": display_path(&locations.default_video_dir, &locations.home),
        "audio_dir": display_path(&locations.default_audio_dir, &locations.home),
        "platform_dirs": true,
        "name": DEFAULT_SINGLE_TEMPLATE,
        "collection_name": DEFAULT_COLLECTION_TEMPLATE,
        "thumbnail": true,
        "tags": true,
        "normalize": false,
        "subs": [],
        "skip_existing": true,
        "overwrite": false,
        "jobs": 3,
        "limit_rate": "0",
        "retries": 3,
        "usage_reminder_every_launch": false,
    });
    match defaults {
        Value::Object(map) => map,
        _ => unreachable!("the defaults are an object literal"),
    }
}

#[derive(Serialize)]
pub struct SettingsView {
    /// Effective values: the file's where set, else the defaults.
    values: Map<String, Value>,
    defaults: Map<String, Value>,
    error: Option<String>,
}

#[tauri::command]
pub async fn settings_get(state: State<'_, AppState>) -> CommandResult<SettingsView> {
    let locations = state.locations.clone();
    blocking(move || {
        let defaults = setting_defaults(&locations);
        let mut values = defaults.clone();
        let config_text = std::fs::read_to_string(&locations.config_file).unwrap_or_default();
        if let Ok(table) = config_text.parse::<toml::Table>() {
            for (key, value) in table {
                if SETTING_KEYS.contains(&key.as_str()) {
                    values.insert(key, serde_json::to_value(value).map_err(text)?);
                }
            }
        }
        let error = load_config(
            ConfigSource::Default(&locations.config_file),
            &locations.home,
        )
        .err()
        .map(|error| error.to_string());
        Ok(SettingsView {
            values,
            defaults,
            error,
        })
    })
    .await
}

/// Saves changed keys; `null` removes a key so its default applies. The new
/// file is checked with the CLI's own rules before it is written.
#[tauri::command]
pub async fn settings_save(
    state: State<'_, AppState>,
    changes: Map<String, Value>,
) -> CommandResult<()> {
    let locations = state.locations.clone();
    let queue = Arc::clone(&state.queue);
    blocking(move || {
        let mut edits: Vec<ConfigChange<'_>> = Vec::with_capacity(changes.len());
        for (key, value) in &changes {
            let key = SETTING_KEYS
                .iter()
                .find(|known| **known == key)
                .ok_or_else(|| format!("unknown setting '{key}'"))?;
            edits.push((key, toml_item(value)?));
        }
        let config_file = &locations.config_file;
        let directory = config_file.parent().unwrap_or(Path::new("."));
        write_values(config_file, &edits, |text| {
            parse_config(text, config_file, directory, &locations.home)
                .map(drop)
                .map_err(|error| error.to_string())
        })
        .map_err(|error| error.reason)?;
        let jobs = load_config(ConfigSource::Default(config_file), &locations.home)
            .ok()
            .and_then(|loaded| loaded.values.jobs)
            .map_or(3, |jobs| usize::from(jobs.get()));
        queue.set_slots(jobs);
        Ok(())
    })
    .await
}

fn toml_item(value: &Value) -> CommandResult<Option<toml_edit::Item>> {
    Ok(Some(match value {
        Value::Null => return Ok(None),
        Value::Bool(flag) => toml_edit::value(*flag),
        Value::Number(number) => toml_edit::value(
            number
                .as_i64()
                .ok_or_else(|| format!("{number} is not a whole number"))?,
        ),
        Value::String(text) => toml_edit::value(text.as_str()),
        Value::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                array.push(item.as_str().ok_or("lists hold text only")?);
            }
            toml_edit::value(array)
        }
        Value::Object(_) => return Err("tables are not settings".to_owned()),
    }))
}

#[tauri::command]
pub fn prefs_save(app: AppHandle, state: State<'_, AppState>, prefs: Prefs) -> CommandResult<()> {
    prefs.save(&state.locations.data_dir).map_err(text)?;
    *state.prefs.lock().map_err(text)? = prefs;
    crate::tray::show(&app, prefs.menu_bar);
    app.set_theme(prefs.theme.window_theme());
    Ok(())
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> CommandResult<Option<String>> {
    blocking(move || {
        Ok(app
            .dialog()
            .file()
            .blocking_pick_folder()
            .and_then(|folder| folder.into_path().ok())
            .map(|path| path.display().to_string()))
    })
    .await
}

/// A link on the clipboard, only when watching is on. Anything that is not
/// one http(s) URL stays out of the webview.
#[tauri::command]
pub fn clipboard_link(app: AppHandle, state: State<'_, AppState>) -> CommandResult<Option<String>> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    if !state.prefs.lock().map_err(text)?.watch_clipboard {
        return Ok(None);
    }
    let Ok(clipboard) = app.clipboard().read_text() else {
        // Empty or non-text clipboard.
        return Ok(None);
    };
    Ok(parse_http_url(clipboard.trim()).map(String::from))
}

// ---------- grab ----------

#[derive(Serialize)]
pub struct PreviewItem {
    index: usize,
    title: String,
    uploader: Option<String>,
    platform: String,
    duration_s: Option<f64>,
    upload_date: Option<String>,
    thumbnail: Option<String>,
    /// Largest video short side the site offers (1080 for 1920×1080).
    max_short_side: Option<u32>,
    url: String,
    /// `in library`, `duplicate` or the failure message.
    note: Option<String>,
    ready: bool,
}

#[derive(Serialize)]
pub struct Preview {
    collection: Option<String>,
    items: Vec<PreviewItem>,
}

/// Sources in the URL bar or a dropped link file: one URL, a comma list of
/// URLs, or link-file text with one link per line (spec §3.2, §3.3).
fn sources_from_text(input: &str) -> CommandResult<Vec<SourceItem>> {
    let input = input.trim();
    if input.contains('\n') {
        let sources: Vec<SourceItem> = parse_link_text(input)
            .map(|line| match line {
                LinkLine::Url(url) => SourceItem::Url(url),
                LinkLine::Invalid { line_number, text } => SourceItem::Invalid {
                    origin: "dropped text".to_owned(),
                    line_number,
                    text: text.to_owned(),
                },
            })
            .collect();
        return if sources.is_empty() {
            Err("no links found".to_owned())
        } else {
            Ok(sources)
        };
    }
    split_comma_list(input)
        .into_iter()
        .map(|piece| {
            parse_http_url(piece)
                .map(SourceItem::Url)
                .ok_or_else(|| format!("not a link: {piece}"))
        })
        .collect()
}

#[tauri::command]
pub async fn resolve_link(state: State<'_, AppState>, input: String) -> CommandResult<Preview> {
    let runner = Arc::clone(&state.runner);
    let locations = state.locations.clone();
    let queue = blocking(move || {
        let sources = sources_from_text(&input)?;
        let prepared = runner.prepare(&GrabOptions::default())?;
        let extractor = YtDlp::new(prepared.engine.clone(), prepared.settings.retries, env_var);
        let cancel = CancelFlag::new();
        let options = ResolveOptions {
            items: None,
            jobs: prepared.settings.jobs,
            cancel: &cancel,
        };
        let queue = resolve_sources(&extractor, &sources, &options, &mut |_| {});
        let library = Library::load(&locations.data_dir).unwrap_or_default();
        let recipe = grabbr::recipe::OutputRecipe::new(&prepared.settings, None);
        Ok((queue, library, recipe))
    })
    .await?;
    let (queue, library, recipe) = queue;
    let preview = preview_of(&queue, &library, &recipe);
    *state.preview.lock().map_err(text)? = queue;
    Ok(preview)
}

fn preview_of(
    queue: &[QueueItem],
    library: &Library,
    recipe: &grabbr::recipe::OutputRecipe,
) -> Preview {
    let mut collection = None;
    let items = queue
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let url = item.url.clone().unwrap_or_default();
            match &item.state {
                QueueState::Ready(ready) => {
                    let info = &ready.info;
                    let platform = info.platform();
                    if let Some(place) = &ready.collection {
                        collection.get_or_insert_with(|| place.title.clone());
                    }
                    let in_library = library.contains(platform.as_str(), &info.id, recipe);
                    PreviewItem {
                        index,
                        title: info.title.clone(),
                        uploader: info.uploader.clone(),
                        platform: platform.as_str().to_owned(),
                        duration_s: info.duration_s,
                        upload_date: info.upload_date.clone(),
                        thumbnail: grabbr::select::largest_thumbnail(&info.thumbnails)
                            .map(|thumb| thumb.url.clone()),
                        max_short_side: info
                            .streams
                            .iter()
                            .filter_map(|stream| stream.short_side())
                            .max(),
                        url,
                        note: in_library.then(|| "in library".to_owned()),
                        ready: true,
                    }
                }
                QueueState::Duplicate { .. } => failed_preview(index, url, "duplicate".to_owned()),
                QueueState::Failed(failure) => failed_preview(index, url, failure.message.clone()),
            }
        })
        .collect();
    Preview { collection, items }
}

fn failed_preview(index: usize, url: String, note: String) -> PreviewItem {
    PreviewItem {
        index,
        title: url.clone(),
        uploader: None,
        platform: String::new(),
        duration_s: None,
        upload_date: None,
        thumbnail: None,
        max_short_side: None,
        url,
        note: Some(note),
        ready: false,
    }
}

#[derive(Serialize, Default)]
pub struct Estimate {
    /// Sum over the items whose size is known.
    est_bytes: u64,
    /// Items whose size the site does not report.
    unknown: usize,
    /// Quality of the first item.
    quality: String,
    /// Codecs of the first item's MP4, `H.264 + AAC` style, as in mock 01.
    codecs: Option<String>,
    /// Final path of the first item.
    path: Option<String>,
    /// First reason an item cannot be grabbed with these options.
    problem: Option<String>,
}

/// Plans the chosen items as a dry run: total size, quality and the first
/// final path, for the line under the Grab button.
#[tauri::command]
pub async fn estimate(
    state: State<'_, AppState>,
    indexes: Vec<usize>,
    options: GrabOptions,
) -> CommandResult<Estimate> {
    let items: Vec<QueueItem> = {
        let preview = state.preview.lock().map_err(text)?;
        indexes
            .iter()
            .filter_map(|index| preview.get(*index).cloned())
            .collect()
    };
    let runner = Arc::clone(&state.runner);
    let home = state.locations.home.clone();
    blocking(move || {
        let prepared = runner.prepare(&options)?;
        let codecs = match (
            prepared.settings.format,
            items.first().map(|item| &item.state),
        ) {
            (Format::Mp4, Some(QueueState::Ready(ready))) => {
                mp4_codecs(&ready.info.streams, prepared.settings.quality)
            }
            _ => None,
        };
        let found: Mutex<Estimate> = Mutex::new(Estimate {
            codecs,
            ..Estimate::default()
        });
        let sink = |event: &Event<'_>| {
            let mut found = found.lock().expect("no panics while holding the lock");
            match event {
                Event::Resolved(ResolvedEvent {
                    est_bytes,
                    quality,
                    path,
                    ..
                }) => {
                    match est_bytes {
                        Some(bytes) => found.est_bytes += bytes,
                        None => found.unknown += 1,
                    }
                    if found.quality.is_empty() {
                        found.quality = (*quality).to_owned();
                        found.path = path.map(|path| display_path(path, &home));
                    }
                }
                Event::Failed { failure, .. } if found.problem.is_none() => {
                    found.problem = Some(failure.message.clone());
                }
                _ => {}
            }
        };
        runner.execute(&prepared, items, true, &CancelFlag::new(), &sink);
        found.into_inner().map_err(text)
    })
    .await
}

/// `H.264 + AAC` for the streams the run picks (spec §4.1); the audio is
/// always AAC in the file, since other codecs are converted. `None` when
/// the video codec is unknown or nothing can be picked.
fn mp4_codecs(streams: &[Stream], quality: VideoQuality) -> Option<String> {
    let selection = select_mp4(streams, quality).ok()?;
    let video = match selection.video?.video_codec? {
        VideoCodec::H264 => "H.264",
        VideoCodec::Hevc => "HEVC",
        VideoCodec::Av1 => "AV1",
        VideoCodec::Vp9 => "VP9",
        VideoCodec::Unknown | VideoCodec::Other => return None,
    };
    Some(match selection.audio {
        Some(_) => format!("{video} + AAC"),
        None => video.to_owned(),
    })
}

/// Queues the chosen preview items.
#[tauri::command]
pub fn grab(
    state: State<'_, AppState>,
    indexes: Vec<usize>,
    options: GrabOptions,
) -> CommandResult<Vec<JobId>> {
    let chosen: HashSet<usize> = indexes.into_iter().collect();
    let items: Vec<QueueItem> = state
        .preview
        .lock()
        .map_err(text)?
        .iter()
        .enumerate()
        .filter(|(index, item)| {
            chosen.contains(index) && matches!(item.state, QueueState::Ready(_))
        })
        .map(|(_, item)| item.clone())
        .collect();
    queue_items(&state, items, &options)
}

fn queue_items(
    state: &AppState,
    items: Vec<QueueItem>,
    options: &GrabOptions,
) -> CommandResult<Vec<JobId>> {
    let locations = &state.locations;
    let file = load_config(
        ConfigSource::Default(&locations.config_file),
        &locations.home,
    )
    .map_err(text)?
    .values;
    // Refuse invalid choices now rather than failing every item later.
    let choices = options.choices(&file)?;
    let format = choices.format.extension();
    let quality = match choices.format {
        grabbr::format::Format::Mp4 => choices
            .overrides
            .quality
            .or(file.quality)
            .unwrap_or(grabbr::format::VideoQuality::DEFAULT)
            .to_string(),
        grabbr::format::Format::Mp3 => format!(
            "{}k",
            choices
                .overrides
                .bitrate
                .or(file.bitrate)
                .unwrap_or(grabbr::format::AudioBitrate::DEFAULT)
        ),
    };
    Ok(state.queue.add(items, options, (format, quality)))
}

/// One-click mode and the mini window: resolve and queue everything.
#[tauri::command]
pub async fn grab_now(
    state: State<'_, AppState>,
    input: String,
    options: GrabOptions,
) -> CommandResult<Vec<JobId>> {
    let runner = Arc::clone(&state.runner);
    let queue = blocking(move || {
        let sources = sources_from_text(&input)?;
        let prepared = runner.prepare(&options)?;
        let extractor = YtDlp::new(prepared.engine.clone(), prepared.settings.retries, env_var);
        let cancel = CancelFlag::new();
        let resolve_options = ResolveOptions {
            items: None,
            jobs: prepared.settings.jobs,
            cancel: &cancel,
        };
        Ok((
            resolve_sources(&extractor, &sources, &resolve_options, &mut |_| {}),
            options,
        ))
    })
    .await?;
    let (items, options) = queue;
    queue_items(&state, items, &options)
}

// ---------- queue ----------

#[tauri::command]
pub fn queue_snapshot(state: State<'_, AppState>) -> Vec<JobView> {
    state.queue.snapshot()
}

#[tauri::command]
pub fn job_action(state: State<'_, AppState>, id: JobId, action: String) -> CommandResult<()> {
    let queue = &state.queue;
    match action.as_str() {
        "pause" => queue.pause(id),
        "resume" => queue.resume(id),
        "retry" => queue.retry(id),
        "remove" => queue.remove(id),
        other => return Err(format!("unknown job action '{other}'")),
    }
    Ok(())
}

#[tauri::command]
pub fn queue_action(state: State<'_, AppState>, action: String) -> CommandResult<()> {
    let queue = &state.queue;
    match action.as_str() {
        "pause_all" => queue.pause_all(),
        "resume_all" => queue.resume_all(),
        "clear_finished" => queue.clear_finished(),
        other => return Err(format!("unknown queue action '{other}'")),
    }
    Ok(())
}

// ---------- library ----------

#[derive(Serialize)]
pub struct LibraryView {
    entries: Vec<LibraryEntry>,
    /// Paths that are no longer on disk.
    missing: Vec<String>,
    error: Option<String>,
}

#[tauri::command]
pub async fn library_list(state: State<'_, AppState>) -> CommandResult<LibraryView> {
    let data_dir = state.locations.data_dir.clone();
    blocking(move || {
        Ok(match Library::load(&data_dir) {
            Ok(library) => {
                let entries = library.entries().to_vec();
                let missing = entries
                    .iter()
                    .filter(|entry| !entry.path.exists())
                    .map(|entry| entry.path.display().to_string())
                    .collect();
                LibraryView {
                    entries,
                    missing,
                    error: None,
                }
            }
            Err(error) => LibraryView {
                entries: Vec::new(),
                missing: Vec::new(),
                error: Some(error.to_string()),
            },
        })
    })
    .await
}

/// Forgets the entry; the file itself stays where it is.
#[tauri::command]
pub async fn library_remove(
    state: State<'_, AppState>,
    entry: LibraryEntry,
) -> CommandResult<bool> {
    let data_dir = state.locations.data_dir.clone();
    blocking(move || library::remove(&data_dir, &entry).map_err(text)).await
}

/// Opening and revealing only work for files grab saved and the output
/// folders: the webview never names an arbitrary path to the opener.
fn allowed_path(state: &AppState, path: &str) -> CommandResult<PathBuf> {
    let requested = PathBuf::from(path);
    let locations = &state.locations;
    let file = load_config(
        ConfigSource::Default(&locations.config_file),
        &locations.home,
    )
    .map(|loaded| loaded.values)
    .unwrap_or_default();
    let folders = [
        file.video_dir
            .unwrap_or_else(|| locations.default_video_dir.clone()),
        file.audio_dir
            .unwrap_or_else(|| locations.default_audio_dir.clone()),
    ];
    let saved = Library::load(&locations.data_dir)
        .map(|library| {
            library
                .entries()
                .iter()
                .any(|entry| entry.path == requested)
        })
        .unwrap_or(false);
    let finished = state
        .queue
        .finished_paths()
        .iter()
        .any(|done| Path::new(done) == requested);
    if saved || finished || folders.contains(&requested) {
        Ok(requested)
    } else {
        Err("grab only opens files it saved".to_owned())
    }
}

#[tauri::command]
pub fn open_path(app: AppHandle, state: State<'_, AppState>, path: String) -> CommandResult<()> {
    let path = allowed_path(&state, &path)?;
    app.opener()
        .open_path(path.display().to_string(), None::<&str>)
        .map_err(text)
}

#[tauri::command]
pub fn reveal_path(app: AppHandle, state: State<'_, AppState>, path: String) -> CommandResult<()> {
    let path = allowed_path(&state, &path)?;
    app.opener().reveal_item_in_dir(path).map_err(text)
}

/// The output folder for the format, created when missing so it can open.
#[tauri::command]
pub fn open_output_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    audio: bool,
) -> CommandResult<()> {
    let locations = &state.locations;
    let file = load_config(
        ConfigSource::Default(&locations.config_file),
        &locations.home,
    )
    .map(|loaded| loaded.values)
    .unwrap_or_default();
    let folder = if audio {
        file.audio_dir
            .unwrap_or_else(|| locations.default_audio_dir.clone())
    } else {
        file.video_dir
            .unwrap_or_else(|| locations.default_video_dir.clone())
    };
    std::fs::create_dir_all(&folder).map_err(text)?;
    app.opener()
        .open_path(folder.display().to_string(), None::<&str>)
        .map_err(text)
}

// ---------- engine ----------

#[derive(Serialize)]
pub struct EnginePartView {
    name: &'static str,
    version: Option<String>,
    problem: Option<String>,
    path: Option<String>,
}

#[tauri::command]
pub async fn engine_status(state: State<'_, AppState>) -> CommandResult<Vec<EnginePartView>> {
    let data_dir = state.locations.data_dir.clone();
    blocking(move || {
        let report = inspect(Some(&data_dir), env_var);
        Ok(EnginePart::ALL
            .into_iter()
            .map(|part| {
                let status = report.part(part);
                EnginePartView {
                    name: part.name(),
                    version: status.version.as_ref().ok().map(ToString::to_string),
                    problem: status
                        .version
                        .as_ref()
                        .err()
                        .map(|problem| problem.describe(part)),
                    path: status.path.as_ref().map(|path| path.display().to_string()),
                }
            })
            .collect())
    })
    .await
}

/// Spec §11.3: yt-dlp only, from its official releases, signature checked.
#[tauri::command]
pub async fn update_engine(state: State<'_, AppState>) -> CommandResult<String> {
    let data_dir = state.locations.data_dir.clone();
    blocking(move || {
        let asset = current_asset_name().ok_or("no yt-dlp build for this machine")?;
        let engine_dir = engine_dir(&data_dir);
        let request = UpdateRequest {
            engine_dir: &engine_dir,
            asset,
            public_key: YT_DLP_PUBLIC_KEY,
        };
        match update_yt_dlp(&GithubReleases::new(), &request, env_var).map_err(text)? {
            UpdateOutcome::Updated(tag) => Ok(format!("yt-dlp updated to {tag}")),
            UpdateOutcome::AlreadyLatest(tag) => Ok(format!("yt-dlp is up to date ({tag})")),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(id: &str, video: Option<VideoCodec>, audio: Option<&str>, height: u32) -> Stream {
        Stream {
            id: id.to_owned(),
            video_codec: video,
            audio_codec: audio.map(str::to_owned),
            width: video.map(|_| height * 16 / 9),
            height: video.map(|_| height),
            ..Stream::default()
        }
    }

    #[test]
    fn mp4_codecs_name_the_picked_streams() {
        let streams = [
            stream("v", Some(VideoCodec::H264), None, 1080),
            stream("a", None, Some("opus"), 0),
        ];
        let codecs = mp4_codecs(&streams, VideoQuality::DEFAULT);
        assert_eq!(codecs.as_deref(), Some("H.264 + AAC"));
        let silent = [stream("v", Some(VideoCodec::Vp9), None, 720)];
        assert_eq!(
            mp4_codecs(&silent, VideoQuality::DEFAULT).as_deref(),
            Some("VP9")
        );
        let unknown = [stream(
            "v",
            Some(VideoCodec::Unknown),
            Some("mp4a.40.2"),
            720,
        )];
        assert_eq!(mp4_codecs(&unknown, VideoQuality::DEFAULT), None);
    }

    #[test]
    fn sources_from_one_url_a_list_or_lines() {
        assert_eq!(sources_from_text(" https://a.example/1 ").unwrap().len(), 1);
        assert_eq!(
            sources_from_text("https://a.example/1,https://b.example/2")
                .unwrap()
                .len(),
            2
        );
        let lines = sources_from_text("# mine\nhttps://a.example/1\nnot a link\n").unwrap();
        assert!(matches!(
            lines[1],
            SourceItem::Invalid { line_number: 3, .. }
        ));
        assert!(
            sources_from_text("hello")
                .unwrap_err()
                .contains("not a link")
        );
    }

    #[test]
    fn settings_values_become_toml() {
        assert!(toml_item(&Value::Null).unwrap().is_none());
        let item = toml_item(&json!(["en", "de"])).unwrap().unwrap();
        assert_eq!(item.to_string().trim(), r#"["en", "de"]"#);
        assert!(toml_item(&json!(1.5)).is_err());
        assert!(toml_item(&json!({"a": 1})).is_err());
    }

    #[test]
    fn home_paths_are_shortened() {
        let home = Path::new("/Users/ana");
        assert_eq!(
            display_path(Path::new("/Users/ana/Movies/grab"), home),
            "~/Movies/grab"
        );
        assert_eq!(display_path(Path::new("/Volumes/x"), home), "/Volumes/x");
    }
}

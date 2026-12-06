//! The yt-dlp extractor: resolution through `-J`, transfers through a
//! download run that reports progress as machine-readable lines.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cancel::CancelFlag;
use crate::engine::check::Engine;
use crate::engine::command::{OutputStream, StreamingError, run_streaming, yt_dlp_command};
use crate::media::{FailureCode, ItemFailure, ItemInfo};
use crate::run_control::Retries;
use crate::source::Url;

use super::ytdlp_errors::{failure_code, short_message};
use super::ytdlp_json::{parse_item, parse_resolved};
use super::{
    Entry, Extractor, Resolved, TransferObserver, TransferProgress, TransferRequest,
    TransferredFiles,
};

/// Reads one process environment variable; a plain function so the
/// extractor stays `Sync` and tests can pass a fixed environment.
pub type EnvReader = fn(&str) -> Option<OsString>;

const PROGRESS_PREFIX: &str = "GRABPROGRESS ";
const PROGRESS_TEMPLATE: &str = "download:GRABPROGRESS %(info.format_id)s \
     %(progress.downloaded_bytes)s %(progress.total_bytes)s \
     %(progress.total_bytes_estimate)s %(progress.speed)s";
/// Each finished file is listed as `<format id>\t<path>`.
const FILES_LIST: &str = "files.tsv";
const FILES_TEMPLATE: &str = "after_move:%(format_id)s\t%(filepath)s";
const SUBTITLE_STEM: &str = "subs";
const SOCKET_TIMEOUT_S: &str = "30";
/// Longest wait in the `2^(k-1)` series for the largest `--retries` (10).
const RETRY_SLEEP: &str = "exp=1:512";

pub struct YtDlp {
    engine: Engine,
    retries: Retries,
    read_env: EnvReader,
}

impl YtDlp {
    pub fn new(engine: Engine, retries: Retries, read_env: EnvReader) -> Self {
        Self {
            engine,
            retries,
            read_env,
        }
    }

    fn command(&self) -> Command {
        let mut command = yt_dlp_command(&self.engine.yt_dlp, &self.engine.deno, self.read_env);
        command
            .args(["--no-cache-dir", "--socket-timeout", SOCKET_TIMEOUT_S])
            .args(retry_arguments(self.retries));
        command
    }

    /// Runs `-J` and parses stdout with `parse`.
    fn dump_json<T>(
        &self,
        mut command: Command,
        url: &str,
        cancel: &CancelFlag,
        parse: impl FnOnce(&str) -> Result<T, String>,
    ) -> Result<T, ItemFailure> {
        command.arg("--").arg(url);
        let mut json = String::new();
        let finished = run_streaming(command, cancel, &mut |stream, line| {
            if stream == OutputStream::Stdout {
                json.push_str(line);
            }
        })
        .map_err(streaming_failure)?;
        if !finished.success {
            return Err(engine_failure(&finished.error_line));
        }
        parse(&json).map_err(|message| ItemFailure::new(FailureCode::EngineError, message))
    }
}

impl Extractor for YtDlp {
    fn resolve(&self, url: &Url, cancel: &CancelFlag) -> Result<Resolved, ItemFailure> {
        let mut command = self.command();
        command.args(["-J", "--flat-playlist"]);
        self.dump_json(command, url.as_str(), cancel, |json| {
            parse_resolved(json, url.as_str()).map_err(|error| error.to_string())
        })
    }

    fn fetch(&self, entry: &Entry, cancel: &CancelFlag) -> Result<ItemInfo, ItemFailure> {
        let mut command = self.command();
        command.args(["-J", "--no-playlist"]);
        self.dump_json(command, &entry.url, cancel, |json| {
            parse_item(json, &entry.url).map_err(|error| error.to_string())
        })
    }

    fn transfer(
        &self,
        request: &TransferRequest<'_>,
        observer: &mut dyn TransferObserver,
        cancel: &CancelFlag,
    ) -> Result<TransferredFiles, ItemFailure> {
        let files_list = request.work_dir.join(FILES_LIST);
        // A list from an interrupted run would name files twice.
        remove_if_present(&files_list)?;
        let mut command = self.command();
        add_transfer_arguments(&mut command, request, &self.engine.ffmpeg, &files_list);
        let mut tracker = ProgressTracker::new(request.expected_bytes);
        let finished = run_streaming(command, cancel, &mut |stream, line| match line
            .strip_prefix(PROGRESS_PREFIX)
        {
            Some(fields) if stream == OutputStream::Stdout => {
                if let Some(progress) = tracker.update(fields) {
                    observer.progress(progress);
                }
            }
            _ => observer.engine_line(line),
        })
        .map_err(streaming_failure)?;
        if !finished.success {
            return Err(engine_failure(&finished.error_line));
        }
        collect_files(request, &files_list)
    }
}

fn add_transfer_arguments(
    command: &mut Command,
    request: &TransferRequest<'_>,
    ffmpeg: &Path,
    files_list: &Path,
) {
    let mut media_template = request.work_dir.as_os_str().to_owned();
    media_template.push("/%(format_id)s.%(ext)s");
    let mut subtitle_template = OsString::from("subtitle:");
    subtitle_template.push(request.work_dir);
    subtitle_template.push(format!("/{SUBTITLE_STEM}.%(ext)s"));
    command
        .args(["--no-playlist", "--no-mtime", "--continue", "--newline"])
        .args(["--progress-template", PROGRESS_TEMPLATE])
        .arg("--ffmpeg-location")
        .arg(ffmpeg)
        .arg("-f")
        .arg(request.stream_ids.join(","))
        .arg("-o")
        .arg(media_template)
        .arg("-o")
        .arg(subtitle_template)
        .args(["--print-to-file", FILES_TEMPLATE])
        .arg(files_list);
    if let Some(rate) = request.rate_limit {
        command.args(["--limit-rate", &rate.to_string()]);
    }
    if !request.subtitle_languages.is_empty() {
        command
            .arg("--write-subs")
            .args(["--sub-langs", &request.subtitle_languages.join(",")])
            .args(["--sub-format", "srt/vtt/ttml/best", "--convert-subs", "srt"]);
        if request.automatic_subtitles {
            // yt-dlp prefers an uploaded track over an automatic one for the
            // same language, which is the order spec §6.2 asks for.
            command.arg("--write-auto-subs");
        }
    }
    command.arg("--").arg(request.page_url);
}

/// `--retries N` for every kind of request the engine makes, with the
/// `2^(k-1)` second delays of spec §8.2.
fn retry_arguments(retries: Retries) -> Vec<String> {
    let count = retries.get().to_string();
    let mut arguments = Vec::with_capacity(12);
    for flag in ["--retries", "--fragment-retries", "--extractor-retries"] {
        arguments.push(flag.to_owned());
        arguments.push(count.clone());
    }
    for kind in ["http:", "fragment:", "extractor:"] {
        arguments.push("--retry-sleep".to_owned());
        arguments.push(format!("{kind}{RETRY_SLEEP}"));
    }
    arguments
}

fn collect_files(
    request: &TransferRequest<'_>,
    files_list: &Path,
) -> Result<TransferredFiles, ItemFailure> {
    let listing = fs::read_to_string(files_list).map_err(|error| {
        ItemFailure::new(
            FailureCode::EngineError,
            format!("the engine did not list its files: {error}"),
        )
    })?;
    let by_id: BTreeMap<&str, &str> = listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .collect();
    let streams = request
        .stream_ids
        .iter()
        .map(|id| {
            by_id
                .get(id)
                .map(PathBuf::from)
                .filter(|path| path.is_file())
                .ok_or_else(|| {
                    ItemFailure::new(
                        FailureCode::EngineError,
                        format!("stream {id} was not downloaded"),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let subtitles = request
        .subtitle_languages
        .iter()
        .map(|language| {
            let path = request
                .work_dir
                .join(format!("{SUBTITLE_STEM}.{language}.srt"));
            ((*language).to_owned(), path)
        })
        .filter(|(_, path)| path.is_file())
        .collect();
    Ok(TransferredFiles { streams, subtitles })
}

fn remove_if_present(path: &Path) -> Result<(), ItemFailure> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ItemFailure::new(
            FailureCode::WriteDenied,
            format!("cannot clear {}: {error}", path.display()),
        )),
    }
}

fn engine_failure(error_line: &str) -> ItemFailure {
    let message = short_message(error_line);
    let message = if message.is_empty() {
        "the engine failed without a message"
    } else {
        message
    };
    ItemFailure::new(failure_code(error_line), message)
}

fn streaming_failure(error: StreamingError) -> ItemFailure {
    match error {
        StreamingError::Cancelled => ItemFailure::new(FailureCode::Cancelled, "cancelled"),
        StreamingError::Spawn(error) => ItemFailure::new(
            FailureCode::EngineError,
            format!("cannot start yt-dlp: {error}"),
        ),
    }
}

/// Adds up progress over all streams of an item. Each stream's count only
/// grows, so bytes received again after a retry are not counted twice.
#[derive(Debug)]
struct ProgressTracker {
    expected_bytes: Option<u64>,
    received: BTreeMap<String, u64>,
    totals: BTreeMap<String, u64>,
}

impl ProgressTracker {
    fn new(expected_bytes: Option<u64>) -> Self {
        Self {
            expected_bytes,
            received: BTreeMap::new(),
            totals: BTreeMap::new(),
        }
    }

    /// Fields: `<id> <downloaded> <total> <estimate> <speed>`, `NA` when unknown.
    fn update(&mut self, fields: &str) -> Option<TransferProgress> {
        let mut parts = fields.split_whitespace();
        let id = parts.next()?;
        let number = |text: Option<&str>| {
            text.and_then(|text| text.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value >= 0.0)
        };
        let downloaded = number(parts.next())? as u64;
        let total = number(parts.next()).or(number(parts.next()));
        let speed = number(parts.next()).unwrap_or(0.0) as u64;
        let entry = self.received.entry(id.to_owned()).or_default();
        *entry = (*entry).max(downloaded);
        if let Some(total) = total {
            self.totals.insert(id.to_owned(), total as u64);
        }
        let bytes: u64 = self.received.values().sum();
        let total_bytes = self
            .expected_bytes
            .or_else(|| (!self.totals.is_empty()).then(|| self.totals.values().sum()))
            .map(|total: u64| total.max(bytes));
        let eta_s = match total_bytes {
            Some(total) if speed > 0 => Some((total - bytes) as f64 / speed as f64),
            _ => None,
        };
        Some(TransferProgress {
            bytes,
            total_bytes,
            speed_bps: speed,
            eta_s,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_cover_every_request_kind_with_doubling_delays() {
        let arguments = retry_arguments("4".parse().unwrap());
        let text = arguments.join(" ");
        assert!(text.contains("--retries 4 --fragment-retries 4 --extractor-retries 4"));
        assert!(text.contains("--retry-sleep http:exp=1:512"));
        assert!(text.contains("--retry-sleep extractor:exp=1:512"));
    }

    #[test]
    fn transfer_arguments_name_streams_rate_and_subtitles() {
        let work = Path::new("/w/item");
        let request = TransferRequest {
            page_url: "https://v.example/1",
            stream_ids: &["137", "140"],
            work_dir: work,
            rate_limit: Some(1_048_576),
            retries: Retries::DEFAULT,
            subtitle_languages: &["en", "pt-BR"],
            automatic_subtitles: true,
            expected_bytes: None,
        };
        let mut command = Command::new("yt-dlp");
        add_transfer_arguments(
            &mut command,
            &request,
            Path::new("/e/ffmpeg"),
            Path::new("/w/item/files.tsv"),
        );
        let arguments: Vec<String> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let text = arguments.join(" ");
        assert!(text.contains("-f 137,140"));
        assert!(text.contains("-o /w/item/%(format_id)s.%(ext)s"));
        assert!(text.contains("--limit-rate 1048576"));
        assert!(text.contains("--sub-langs en,pt-BR"));
        assert!(text.contains("--write-auto-subs"));
        assert!(text.contains("--ffmpeg-location /e/ffmpeg"));
        assert_eq!(
            arguments[arguments.len() - 2..],
            ["--", "https://v.example/1"]
        );
    }

    #[test]
    fn progress_adds_streams_and_never_counts_a_byte_twice() {
        let mut tracker = ProgressTracker::new(None);
        let first = tracker.update("137 500 1000 NA 100").unwrap();
        assert_eq!((first.bytes, first.total_bytes), (500, Some(1000)));
        assert_eq!(first.eta_s, Some(5.0));
        // A retry restarts the stream's count; the item total does not drop.
        let retried = tracker.update("137 200 1000 NA 100.5").unwrap();
        assert_eq!(retried.bytes, 500);
        let audio = tracker.update("140 50 NA 300 NA").unwrap();
        assert_eq!(
            (audio.bytes, audio.total_bytes, audio.speed_bps),
            (550, Some(1300), 0)
        );
        assert_eq!(audio.eta_s, None);
        assert!(tracker.update("broken").is_none());
    }

    #[test]
    fn expected_bytes_are_the_total_when_known() {
        let mut tracker = ProgressTracker::new(Some(2_000));
        assert_eq!(
            tracker.update("1 10 NA NA NA").unwrap().total_bytes,
            Some(2_000)
        );
    }

    #[test]
    fn engine_failures_keep_the_short_message() {
        let failure = engine_failure("ERROR: [vimeo] 12: This video is private");
        assert_eq!(failure.code, FailureCode::Private);
        assert_eq!(failure.message, "This video is private");
        assert_eq!(engine_failure("").code, FailureCode::EngineError);
    }
}

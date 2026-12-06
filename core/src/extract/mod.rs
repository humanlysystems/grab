//! The `Extractor` seam (spec §1.2): how sources become items and how an
//! item's streams are transferred. Version 1 has one implementation,
//! [`ytdlp::YtDlp`]; tests use in-memory fakes.

pub mod ytdlp;
pub mod ytdlp_errors;
pub mod ytdlp_json;

use std::path::{Path, PathBuf};

use crate::cancel::CancelFlag;
use crate::media::{ItemFailure, ItemInfo, LiveStatus, Platform};
use crate::run_control::Retries;
use crate::source::Url;

/// What one source URL resolves to.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    Single(Box<ItemInfo>),
    Collection(Collection),
}

/// A playlist, channel or profile, listed without per-item details.
#[derive(Debug, Clone, PartialEq)]
pub struct Collection {
    pub title: String,
    /// In engine order. `None` is an entry the site lists as unavailable;
    /// it still has a position (spec §7.1).
    pub entries: Vec<Option<Entry>>,
}

/// One collection entry before its details are fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub platform: Platform,
    pub id: String,
    pub url: String,
    pub title: Option<String>,
    pub live: LiveStatus,
}

/// Streams and subtitle tracks to transfer for one item.
#[derive(Debug, Clone)]
pub struct TransferRequest<'a> {
    pub page_url: &'a str,
    /// Engine stream IDs; one file is written per ID.
    pub stream_ids: &'a [&'a str],
    pub work_dir: &'a Path,
    /// Bytes per second for this job slot; `None` is unlimited.
    pub rate_limit: Option<u64>,
    pub retries: Retries,
    /// Language tags to fetch as text tracks, converted to SRT.
    pub subtitle_languages: &'a [&'a str],
    /// Allow automatic captions for tags without an uploaded track.
    pub automatic_subtitles: bool,
    /// Estimated total media bytes, for progress when the engine has none.
    pub expected_bytes: Option<u64>,
}

/// Transfer progress for one item, all streams together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransferProgress {
    pub bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub eta_s: Option<f64>,
}

/// Receives what happens during a transfer.
pub trait TransferObserver {
    fn progress(&mut self, progress: TransferProgress);
    /// One line of engine output, for `-v`.
    fn engine_line(&mut self, line: &str);
}

/// Files a transfer left in the work directory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TransferredFiles {
    /// One per requested stream ID, in request order.
    pub streams: Vec<PathBuf>,
    /// `(language, path)` for each subtitle track that arrived.
    pub subtitles: Vec<(String, PathBuf)>,
}

/// Site access. Implementations must be usable from several worker threads.
pub trait Extractor: Sync {
    /// Phase 4: one source URL into an item or a collection listing.
    fn resolve(&self, url: &Url, cancel: &CancelFlag) -> Result<Resolved, ItemFailure>;

    /// Details of one collection entry.
    fn fetch(&self, entry: &Entry, cancel: &CancelFlag) -> Result<ItemInfo, ItemFailure>;

    /// Phase 6: downloads the requested streams into the work directory.
    fn transfer(
        &self,
        request: &TransferRequest<'_>,
        observer: &mut dyn TransferObserver,
        cancel: &CancelFlag,
    ) -> Result<TransferredFiles, ItemFailure>;
}

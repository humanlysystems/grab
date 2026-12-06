//! What a run reports (spec §8.4, §8.5). Front-ends receive every event
//! through an [`EventSink`] and render it as human text or JSON lines.

use std::path::Path;

use crate::extract::TransferProgress;
use crate::format::Format;
use crate::media::ItemFailure;

/// Run-local item ID, assigned in queue order from 1 (spec §8.5).
pub type ItemId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertStep {
    Merge,
    Mp3,
    Trim,
    Normalize,
    Subs,
    Tags,
}

impl ConvertStep {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Mp3 => "mp3",
            Self::Trim => "trim",
            Self::Normalize => "normalize",
            Self::Subs => "subs",
            Self::Tags => "tags",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    InLibrary,
    Duplicate,
}

impl SkipReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InLibrary => "in_library",
            Self::Duplicate => "duplicate",
        }
    }
}

/// Collection title and the item's original 1-based position in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CollectionRef<'a> {
    pub title: &'a str,
    pub index: u32,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedEvent<'a> {
    pub item: ItemId,
    pub url: &'a str,
    pub platform: &'a str,
    pub id: &'a str,
    pub title: &'a str,
    pub uploader: Option<&'a str>,
    pub duration_s: Option<f64>,
    pub collection: Option<CollectionRef<'a>>,
    pub format: Format,
    pub quality: &'a str,
    pub est_bytes: Option<u64>,
    /// `None` when the item will be skipped.
    pub path: Option<&'a Path>,
}

/// Actual trim bounds of a finished item, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrimReport {
    pub start_s: f64,
    pub end_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Summary {
    pub done: u32,
    pub skipped: u32,
    pub failed: u32,
    pub cancelled: u32,
    pub planned: u32,
    pub bytes: u64,
    pub elapsed_s: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event<'a> {
    Resolved(ResolvedEvent<'a>),
    Started {
        item: ItemId,
    },
    Progress {
        item: ItemId,
        progress: TransferProgress,
    },
    Converting {
        item: ItemId,
        step: ConvertStep,
        percent: Option<f64>,
    },
    Done {
        item: ItemId,
        path: &'a Path,
        bytes: u64,
        trim: Option<TrimReport>,
    },
    Skipped {
        item: ItemId,
        reason: SkipReason,
    },
    Failed {
        item: Option<ItemId>,
        url: Option<&'a str>,
        failure: &'a ItemFailure,
        /// Set only for `library_error`: where the file was installed.
        path: Option<&'a Path>,
    },
    /// Human output only; never part of the JSON stream.
    Warning {
        item: Option<ItemId>,
        message: &'a str,
    },
    /// One line of engine output, shown with `-v`.
    EngineLine {
        item: Option<ItemId>,
        line: &'a str,
    },
    Summary(Summary),
}

/// Receives events from every worker thread.
pub trait EventSink: Sync {
    fn emit(&self, event: &Event<'_>);
}

impl<F: Fn(&Event<'_>) + Sync> EventSink for F {
    fn emit(&self, event: &Event<'_>) {
        self(event);
    }
}

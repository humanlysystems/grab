//! Core library of grab.
//!
//! grab downloads videos and audio from web pages and saves them as MP4 or
//! MP3. The `grab` command-line tool and the grab desktop app are thin
//! front-ends over this crate; the behaviour they share is specified in
//! `docs/specs/cli-spec.md` of the repository.
//!
//! The crate covers the whole run: reading sources, resolving them into
//! items, choosing streams, downloading, processing, naming files, the
//! library index, configuration, the usage-terms record, and finding and
//! updating the engine (yt-dlp, ffmpeg, ffprobe, deno).

pub mod cancel;
pub mod config;
pub mod datalock;
pub mod engine;
pub mod error;
pub mod events;
pub mod events_json;
pub mod exit;
pub mod extract;
pub mod format;
pub mod items;
pub mod library;
pub mod locations;
pub mod media;
pub mod paths;
pub mod pipeline;
pub mod process;
pub mod recipe;
pub mod reserve;
pub mod resolve;
pub mod run;
pub mod run_control;
pub mod select;
pub mod settings;
pub mod source;
pub mod subs;
pub mod template;
pub mod terms;
pub mod trim;

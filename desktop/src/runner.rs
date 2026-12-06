//! The real job runner: one core run (spec §3.5 phase 6) per queue item,
//! with settings read fresh from the config file when the item starts.

use std::ffi::OsString;
use std::time::Instant;

use grabbr::cancel::CancelFlag;
use grabbr::config::{ConfigSource, load_config};
use grabbr::engine::caps::Requirements;
use grabbr::engine::check::{Engine, inspect, preflight};
use grabbr::events::{Event, EventSink, Summary};
use grabbr::extract::ytdlp::YtDlp;
use grabbr::locations::Locations;
use grabbr::media::{FailureCode, ItemFailure};
use grabbr::run::{RunOptions, execute};
use grabbr::settings::Settings;
use grabbr::trim::TrimSpec;

use crate::jobs::{JobRequest, Runner};
use crate::options::GrabOptions;

pub fn env_var(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

pub struct EngineRunner {
    pub locations: Locations,
}

/// Settings and engine for one run, or why there are none.
pub struct Prepared {
    pub settings: Settings,
    pub trim: Option<TrimSpec>,
    pub engine: Engine,
}

impl EngineRunner {
    pub fn prepare(&self, options: &GrabOptions) -> Result<Prepared, String> {
        let locations = &self.locations;
        let loaded = load_config(
            ConfigSource::Default(&locations.config_file),
            &locations.home,
        )
        .map_err(|error| error.to_string())?;
        let choices = options.choices(&loaded.values)?;
        let settings = Settings::resolve(choices.overrides, loaded.values, locations)
            .map_err(|error| error.to_string())?;
        let report = inspect(Some(&locations.data_dir), env_var);
        let engine = preflight(&report, &Requirements::for_settings(&settings))
            .map_err(|error| format!("{error}; see Settings → Engine"))?;
        Ok(Prepared {
            settings,
            trim: choices.trim,
            engine,
        })
    }

    /// Runs `queue` with the prepared settings; also used for dry-run
    /// estimates in the Grab panel.
    pub fn execute(
        &self,
        prepared: &Prepared,
        queue: Vec<grabbr::resolve::QueueItem>,
        dry_run: bool,
        cancel: &CancelFlag,
        sink: &dyn EventSink,
    ) -> Summary {
        let extractor = YtDlp::new(prepared.engine.clone(), prepared.settings.retries, env_var);
        let options = RunOptions {
            settings: &prepared.settings,
            trim: prepared.trim.as_ref(),
            dry_run,
            data_dir: &self.locations.data_dir,
            engine: &prepared.engine,
            read_env: env_var,
            cancel,
            started: Instant::now(),
        };
        execute(&extractor, queue, &options, sink)
    }
}

impl Runner for EngineRunner {
    fn run(&self, request: &JobRequest, cancel: &CancelFlag, sink: &dyn EventSink) -> Summary {
        match self.prepare(&request.options) {
            Ok(prepared) => {
                self.execute(&prepared, vec![request.item.clone()], false, cancel, sink)
            }
            Err(message) => {
                let failure = ItemFailure::new(FailureCode::EngineError, message);
                sink.emit(&Event::Failed {
                    item: Some(request.item.id),
                    url: request.item.url.as_deref(),
                    failure: &failure,
                    path: None,
                });
                Summary {
                    failed: 1,
                    ..Summary::default()
                }
            }
        }
    }
}

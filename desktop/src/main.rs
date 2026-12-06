//! grab desktop: the Tauri shell over `grabbr`. The screens follow
//! `docs/design/mocks/index.html`; the config, terms record, library and
//! engine bundle are the same files the CLI uses.

// No console window next to the app on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bundle;
mod commands;
mod jobs;
mod options;
mod prefs;
mod runner;
mod tray;

use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use grabbr::config::{ConfigSource, load_config};
use grabbr::engine::locate::engine_dir;
use grabbr::locations::{self, Locations};
use tauri::{Emitter, Manager, RunEvent};

use crate::commands::AppState;
use crate::jobs::{JobView, Notify, Queue};
use crate::prefs::Prefs;
use crate::runner::EngineRunner;

/// How long quitting waits for running items to stop their engine processes.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let locations = match locations::detect() {
        Ok(locations) => locations,
        Err(error) => {
            eprintln!("grab: {error}");
            return ExitCode::FAILURE;
        }
    };
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| setup(app, locations))
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::accept_terms,
            commands::quit,
            commands::settings_get,
            commands::settings_save,
            commands::prefs_save,
            commands::pick_folder,
            commands::clipboard_link,
            commands::resolve_link,
            commands::estimate,
            commands::grab,
            commands::grab_now,
            commands::queue_snapshot,
            commands::job_action,
            commands::queue_action,
            commands::library_list,
            commands::library_remove,
            commands::open_path,
            commands::reveal_path,
            commands::open_output_folder,
            commands::engine_status,
            commands::update_engine,
            show_main,
        ])
        .build(tauri::generate_context!());
    let app = match app {
        Ok(app) => app,
        Err(error) => {
            eprintln!("grab: cannot start: {error}");
            return ExitCode::FAILURE;
        }
    };
    app.run(|handle, event| {
        if let RunEvent::ExitRequested { .. } = event {
            // Running items are paused, so their partial downloads are kept
            // for the next launch and no engine process outlives the app.
            handle.state::<AppState>().queue.stop_all(STOP_TIMEOUT);
        }
    });
    ExitCode::SUCCESS
}

fn setup(app: &mut tauri::App, locations: Locations) -> Result<(), Box<dyn std::error::Error>> {
    if let Ok(resources) = app.path().resource_dir()
        && let Err(error) =
            bundle::install_missing(&resources.join("engine"), &engine_dir(&locations.data_dir))
    {
        // The engine screen reports missing parts; nothing else to do here.
        eprintln!("grab: cannot install the shipped engine: {error}");
    }
    let handle = app.handle().clone();
    let notify: Notify = Arc::new(move |view: &JobView| {
        // A closed window cannot receive events; the queue goes on.
        let _ = handle.emit("job", view);
    });
    let slots = load_config(
        ConfigSource::Default(&locations.config_file),
        &locations.home,
    )
    .ok()
    .and_then(|loaded| loaded.values.jobs)
    .map_or(3, |jobs| usize::from(jobs.get()));
    let runner = Arc::new(EngineRunner {
        locations: locations.clone(),
    });
    let queue = Queue::new(Arc::clone(&runner) as Arc<dyn jobs::Runner>, notify, slots);
    let prefs = Prefs::load(&locations.data_dir);
    app.handle().set_theme(prefs.theme.window_theme());
    app.manage(AppState {
        locations,
        runner,
        queue,
        prefs: Mutex::new(prefs),
        preview: Mutex::new(Vec::new()),
    });
    tray::setup(app.handle(), prefs.menu_bar)?;
    Ok(())
}

#[tauri::command]
fn show_main(app: tauri::AppHandle) {
    tray::show_main(&app);
}

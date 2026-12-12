//! `grab`: download videos and audio as MP4 or MP3.
//! The command-line contract is `docs/specs/cli-spec.md`.

mod app;
mod args;
mod console;
mod json;
mod render;

use std::env;
use std::io::{self, IsTerminal};
use std::process::{self, ExitCode};

use clap::Parser;
use grabbr::cancel::CancelFlag;
use grabbr::exit::ExitStatus;

fn main() -> ExitCode {
    let cli = args::Cli::parse();
    let stdin = io::stdin();
    let stderr = io::stderr();
    let stdin_is_terminal = stdin.is_terminal();
    let stderr_is_terminal = stderr.is_terminal();
    // A dumb terminal, or a Windows console that refuses escape codes, cannot
    // move the cursor, so it gets line mode. Evaluated last because on Windows
    // it switches the console into escape-code mode.
    let stderr_is_live = stderr_is_terminal
        && env::var_os("TERM").is_none_or(|term| term != "dumb")
        && console::stderr_accepts_escape_codes();
    let no_color_env = env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    let cancel = CancelFlag::new();
    watch_for_interrupts(&cancel);
    let mut stdin_lock = stdin.lock();
    // Unlocked handles: worker threads write events through them.
    let mut stdout = io::stdout();
    let mut stderr = stderr;
    let mut process_io = app::Io {
        stdin: &mut stdin_lock,
        stdout: &mut stdout,
        stderr: &mut stderr,
        stdin_is_terminal,
        stderr_is_terminal,
        stderr_is_live,
        no_color_env,
        cancel: &cancel,
    };
    ExitCode::from(app::run(cli, &mut process_io).code())
}

/// Spec §8.6: the first Ctrl-C or SIGTERM cancels the run, which then
/// reports every unfinished item and exits 130; a second one exits at once.
fn watch_for_interrupts(cancel: &CancelFlag) {
    let cancel = cancel.clone();
    let result = ctrlc::set_handler(move || {
        if cancel.is_cancelled() {
            process::exit(i32::from(ExitStatus::Interrupted.code()));
        }
        cancel.cancel();
    });
    // Without a handler the default signal action still ends the process;
    // only the summary of a cancelled run is lost.
    drop(result);
}

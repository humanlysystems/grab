//! `grab`: download videos and audio as MP4 or MP3.
//! The command-line contract is `docs/specs/cli-spec.md`.

mod app;
mod args;
mod render;

use std::io::{self, IsTerminal};
use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let cli = args::Cli::parse();
    let stdin = io::stdin();
    let stderr = io::stderr();
    let stdin_is_terminal = stdin.is_terminal();
    let stderr_is_terminal = stderr.is_terminal();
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
    };
    ExitCode::from(app::run(cli, &mut process_io).code())
}

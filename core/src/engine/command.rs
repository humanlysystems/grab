//! Launching engine programs in isolation (spec §1.2): a cleared
//! environment, no yt-dlp config files or plugins, and a probe runner that
//! cannot hang grab.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

/// Variables an engine process may inherit: enough to find executables, a
/// home and a temp directory, and the text encoding. Proxy, cookie and
/// engine-override variables are deliberately absent.
pub const ALLOWED_VARIABLES: [&str; 11] = [
    "PATH",
    "HOME",
    "USERPROFILE",
    "SYSTEMROOT",
    "WINDIR",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
];

/// yt-dlp options that switch off its own config files, plugin discovery and
/// JavaScript runtime discovery. Deno is then named explicitly.
const YT_DLP_ISOLATION: [&str; 3] = ["--ignore-config", "--no-plugin-dirs", "--no-js-runtimes"];

const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug)]
pub struct ProbeOutput {
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Error)]
pub enum ProbeError {
    #[error("cannot start: {0}")]
    Spawn(io::Error),
    #[error("did not finish in time")]
    TimedOut,
    #[error("exited with {}: {last_error_line}", status_text(*.code))]
    Failed {
        code: Option<i32>,
        last_error_line: String,
    },
}

/// A command for `program` that inherits only [`ALLOWED_VARIABLES`], read
/// through `read_env` so tests control the environment.
pub fn isolated_command(program: &Path, read_env: impl Fn(&str) -> Option<OsString>) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    for name in ALLOWED_VARIABLES {
        if let Some(value) = read_env(name) {
            command.env(name, value);
        }
    }
    command
}

/// An isolated yt-dlp command with the isolation flags and Deno set.
pub fn yt_dlp_command(
    yt_dlp: &Path,
    deno: &Path,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Command {
    let mut command = isolated_command(yt_dlp, read_env);
    let mut runtime = OsString::from("deno:");
    runtime.push(deno);
    command
        .args(YT_DLP_ISOLATION)
        .arg("--js-runtimes")
        .arg(runtime);
    command
}

/// Runs a short command to completion and returns its output. The process
/// is killed when it runs longer than `timeout`.
pub fn run_probe(mut command: Command, timeout: Duration) -> Result<ProbeOutput, ProbeError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(ProbeError::Spawn)?;
    let stdout = read_on_thread(child.stdout.take());
    let stderr = read_on_thread(child.stderr.take());
    let status = wait_with_deadline(&mut child, Instant::now() + timeout)?;
    let output = ProbeOutput {
        stdout: join_reader(stdout),
        stderr: join_reader(stderr),
    };
    if status.success() {
        return Ok(output);
    }
    let last_error_line = output
        .stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty());
    // copy: cold path, the one line kept for the error message
    Err(ProbeError::Failed {
        code: status.code(),
        last_error_line: last_error_line.unwrap_or("").trim().to_owned(),
    })
}

/// `None` means the process was ended by a signal.
fn status_text(code: Option<i32>) -> String {
    code.map_or_else(|| "a signal".to_owned(), |code| format!("status {code}"))
}

fn wait_with_deadline(child: &mut Child, deadline: Instant) -> Result<ExitStatus, ProbeError> {
    loop {
        if let Some(status) = child.try_wait().map_err(ProbeError::Spawn)? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            // Ignoring kill and wait errors: the process may have just exited,
            // and the timeout is reported either way.
            let _ = child.kill();
            let _ = child.wait();
            return Err(ProbeError::TimedOut);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Reads a pipe to the end on its own thread, so a full pipe never blocks
/// the child while grab waits for it.
fn read_on_thread(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            // A read error leaves the bytes read so far, which is all a probe needs.
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8(bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
    })
}

fn join_reader(reader: thread::JoinHandle<String>) -> String {
    reader.join().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::time::Duration;

    use super::{ALLOWED_VARIABLES, ProbeError, isolated_command, run_probe, yt_dlp_command};

    fn fake_env(name: &str) -> Option<OsString> {
        match name {
            "PATH" => Some("/usr/bin:/bin".into()),
            "HTTPS_PROXY" | "YTDLP_CONFIG" => Some("leak".into()),
            _ => None,
        }
    }

    #[test]
    fn allow_list_has_no_proxy_or_engine_variables() {
        assert!(
            ALLOWED_VARIABLES
                .iter()
                .all(|name| !name.contains("PROXY") && !name.starts_with("YT"))
        );
    }

    #[test]
    fn yt_dlp_always_gets_the_isolation_flags_first() {
        let command = yt_dlp_command(Path::new("/e/yt-dlp"), Path::new("/e/deno"), fake_env);
        let arguments: Vec<_> = command.get_args().collect();
        assert_eq!(
            arguments,
            [
                "--ignore-config",
                "--no-plugin-dirs",
                "--no-js-runtimes",
                "--js-runtimes",
                "deno:/e/deno"
            ]
        );
    }

    #[test]
    #[cfg(unix)]
    fn engine_processes_see_only_allowed_variables() {
        let mut command = isolated_command(Path::new("/usr/bin/env"), fake_env);
        command.env_remove("__CF_USER_TEXT_ENCODING");
        let output = run_probe(command, Duration::from_secs(5)).unwrap();
        assert!(output.stdout.contains("PATH=/usr/bin:/bin"));
        assert!(!output.stdout.contains("leak"), "{}", output.stdout);
    }

    #[test]
    #[cfg(unix)]
    fn probe_returns_stdout() {
        let mut command = isolated_command(Path::new("/bin/sh"), fake_env);
        command.args(["-c", "echo hi"]);
        assert_eq!(
            run_probe(command, Duration::from_secs(5)).unwrap().stdout,
            "hi\n"
        );
    }

    #[test]
    #[cfg(unix)]
    fn probe_stops_a_hung_process() {
        let mut command = isolated_command(Path::new("/bin/sh"), fake_env);
        command.args(["-c", "sleep 5"]);
        let error = run_probe(command, Duration::from_millis(100)).unwrap_err();
        assert!(matches!(error, ProbeError::TimedOut), "{error:?}");
    }

    #[test]
    #[cfg(unix)]
    fn probe_reports_a_failing_process_with_its_last_error_line() {
        let mut command = isolated_command(Path::new("/bin/sh"), fake_env);
        command.args(["-c", "echo first >&2; echo broken library >&2; exit 3"]);
        let error = run_probe(command, Duration::from_secs(5)).unwrap_err();
        assert_eq!(error.to_string(), "exited with status 3: broken library");
    }

    #[test]
    fn probe_reports_a_program_that_cannot_start() {
        let command = isolated_command(Path::new("/nonexistent/grab-test-binary"), fake_env);
        assert!(matches!(
            run_probe(command, Duration::from_secs(5)),
            Err(ProbeError::Spawn(_))
        ));
    }
}

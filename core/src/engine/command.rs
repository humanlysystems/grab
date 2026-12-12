//! Launching engine programs in isolation (spec §1.2): a cleared
//! environment, no yt-dlp config files or plugins, and a probe runner that
//! cannot hang grab.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::cancel::CancelFlag;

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

/// Which pipe a line of engine output came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// How a streamed process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub success: bool,
    /// The last `ERROR:` line on stderr, else the last non-empty one.
    pub error_line: String,
}

#[derive(Debug, Error)]
pub enum StreamingError {
    #[error("cannot start: {0}")]
    Spawn(io::Error),
    #[error("cancelled")]
    Cancelled,
}

/// Runs a long command, handing every output line to `on_line` as it
/// arrives. The process is killed as soon as `cancel` is set.
pub fn run_streaming(
    mut command: Command,
    cancel: &CancelFlag,
    on_line: &mut dyn FnMut(OutputStream, &str),
) -> Result<Finished, StreamingError> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(StreamingError::Spawn)?;
    let (sender, receiver) = mpsc::channel();
    let readers = [
        send_lines(child.stdout.take(), OutputStream::Stdout, sender.clone()),
        send_lines(child.stderr.take(), OutputStream::Stderr, sender),
    ];
    let mut error_line = String::new();
    let mut saw_error_prefix = false;
    loop {
        if cancel.is_cancelled() {
            // Ignoring kill and wait errors: the process may have just exited.
            let _ = child.kill();
            let _ = child.wait();
            return Err(StreamingError::Cancelled);
        }
        match receiver.recv_timeout(POLL_INTERVAL * 5) {
            Ok((stream, line)) => {
                if stream == OutputStream::Stderr && !line.trim().is_empty() {
                    let is_error = line.starts_with("ERROR:");
                    if is_error || !saw_error_prefix {
                        line.trim().clone_into(&mut error_line);
                        saw_error_prefix |= is_error;
                    }
                }
                on_line(stream, &line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    readers.into_iter().for_each(|reader| {
        // A reader thread only ends by finishing its pipe; nothing to report.
        let _ = reader.join();
    });
    let status = child.wait().map_err(StreamingError::Spawn)?;
    Ok(Finished {
        success: status.success(),
        error_line,
    })
}

fn send_lines(
    pipe: Option<impl Read + Send + 'static>,
    stream: OutputStream,
    sender: mpsc::Sender<(OutputStream, String)>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let Some(pipe) = pipe else { return };
        let mut reader = BufReader::new(pipe);
        let mut bytes = Vec::with_capacity(256);
        loop {
            bytes.clear();
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&bytes);
                    let line = line.trim_end_matches(['\n', '\r']).to_owned();
                    if sender.send((stream, line)).is_err() {
                        return;
                    }
                }
            }
        }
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
    // The streaming tests run /bin/sh, so they and their imports are Unix-only.
    #[cfg(unix)]
    use super::{OutputStream, StreamingError, run_streaming};
    #[cfg(unix)]
    use crate::cancel::CancelFlag;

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

    #[test]
    #[cfg(unix)]
    fn streaming_hands_over_lines_and_keeps_the_error_line() {
        let mut command = isolated_command(Path::new("/bin/sh"), fake_env);
        command.args([
            "-c",
            "echo out; echo 'ERROR: bad' >&2; echo later >&2; exit 1",
        ]);
        let mut lines = Vec::new();
        let finished = run_streaming(command, &CancelFlag::new(), &mut |stream, line| {
            lines.push((stream, line.to_owned()));
        })
        .unwrap();
        assert!(!finished.success);
        assert_eq!(finished.error_line, "ERROR: bad");
        assert!(lines.contains(&(OutputStream::Stdout, "out".to_owned())));
        assert!(lines.contains(&(OutputStream::Stderr, "later".to_owned())));
    }

    #[test]
    #[cfg(unix)]
    fn streaming_stops_when_cancelled() {
        let mut command = isolated_command(Path::new("/bin/sh"), fake_env);
        command.args(["-c", "sleep 5"]);
        let cancel = CancelFlag::new();
        cancel.cancel();
        let started = std::time::Instant::now();
        let error = run_streaming(command, &cancel, &mut |_, _| {}).unwrap_err();
        assert!(matches!(error, StreamingError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

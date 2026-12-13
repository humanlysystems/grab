//! Run phases 1–3 of spec §3.5: validate input, check the usage terms, then
//! hand over to the engine.

use std::fmt::Display;
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use grabbr::cancel::CancelFlag;
use grabbr::config::{ConfigSource, load_config};
use grabbr::engine::caps::Requirements;
use grabbr::engine::check::{Engine, inspect, preflight, version_line};
use grabbr::engine::doctor::{CheckStatus, DoctorReport};
use grabbr::engine::github::GithubReleases;
use grabbr::engine::install::{UpdateOutcome, UpdateRequest, update_yt_dlp};
use grabbr::engine::locate::engine_dir;
use grabbr::engine::update::{UpdateError, YT_DLP_PUBLIC_KEY, current_folder_build};
use grabbr::events::EventSink;
use grabbr::exit::ExitStatus;
use grabbr::extract::ytdlp::YtDlp;
use grabbr::locations::{self, Locations};
use grabbr::resolve::{ResolveOptions, SourceItem, resolve_sources};
use grabbr::run::{RunOptions, check_trim_count, execute, exit_status};
use grabbr::settings::Settings;
use grabbr::source::{
    LinkLine, PositionalSource, classify_positional, decode_link_bytes, parse_link_text,
};
use grabbr::terms::{self, TERMS_PROMPT, TERMS_REMINDER, TERMS_TEXT, TERMS_VERSION};

use crate::args::Cli;
use crate::json::{Both, JsonLines};
use crate::render::{LineRenderer, LiveOptions, RenderOptions};

/// Process streams and terminal facts, injected so tests can drive `run`.
pub struct Io<'a> {
    pub stdin: &'a mut dyn BufRead,
    pub stdout: &'a mut (dyn Write + Send),
    pub stderr: &'a mut (dyn Write + Send),
    pub stdin_is_terminal: bool,
    pub stderr_is_terminal: bool,
    /// stderr is a terminal that understands cursor movement (live mode).
    pub stderr_is_live: bool,
    /// `NO_COLOR` is set to a non-empty value.
    pub no_color_env: bool,
    /// Set by Ctrl-C or SIGTERM.
    pub cancel: &'a CancelFlag,
}

/// A run that ends early. `message` is printed as `grab: <message>`.
#[derive(Debug)]
struct Failure {
    status: ExitStatus,
    message: String,
}

fn usage_error(message: impl Display) -> Failure {
    Failure {
        status: ExitStatus::Usage,
        message: message.to_string(),
    }
}

/// Every source of the run in command-line order, read and checked before
/// any network access.
#[derive(Debug, Default)]
struct SourceList {
    items: Vec<SourceItem>,
    uses_stdin: bool,
}

impl SourceList {
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

pub fn run(cli: Cli, io: &mut Io<'_>) -> ExitStatus {
    match run_phases(cli, io) {
        Ok(status) => status,
        Err(failure) => {
            // Ignoring a failed write: there is nowhere left to report it.
            let _ = writeln!(io.stderr, "grab: {}", failure.message);
            failure.status
        }
    }
}

fn run_phases(cli: Cli, io: &mut Io<'_>) -> Result<ExitStatus, Failure> {
    // Phase 1: arguments, config, sources. No network.
    check_meta_flags(&cli)?;
    if cli.version {
        // `--version` always exits 0 (spec §2 rule 8): without a home directory
        // the bundle cannot be found, so only PATH is searched.
        let data_dir = locations::detect().ok().map(|locations| locations.data_dir);
        let engine = version_line(&inspect(data_dir.as_deref(), env_var));
        writeln!(io.stdout, "grab {} · {engine}", env!("CARGO_PKG_VERSION"))
            .map_err(usage_error)?;
        return Ok(ExitStatus::Success);
    }
    if cli.quiet && cli.verbose {
        return Err(usage_error("--quiet and --verbose cannot be used together"));
    }
    let locations = locations::detect().map_err(usage_error)?;
    if cli.doctor {
        return Ok(run_doctor(&cli, &locations, io));
    }
    if cli.update_engine {
        return run_update_engine(&locations, io);
    }
    let config_file: PathBuf = cli
        .config
        .clone()
        .unwrap_or_else(|| locations.config_file.clone());
    let config_source = match &cli.config {
        Some(path) => ConfigSource::Explicit(path),
        None => ConfigSource::Default(&locations.config_file),
    };
    let loaded = load_config(config_source, &locations.home).map_err(usage_error)?;
    for warning in &loaded.warnings {
        write_line(io.stderr, format_args!("warning: {warning}"));
    }
    let already_accepted = terms::is_accepted(loaded.values.terms_accepted_version);
    let reminder_every_launch = loaded.values.usage_reminder_every_launch;
    let settings =
        Settings::resolve(cli.overrides(), loaded.values, &locations).map_err(usage_error)?;
    let sources = read_sources(&cli.sources, io)?;

    if sources.is_empty() && !cli.accept_terms {
        return Err(usage_error("no sources given; see grab --help"));
    }

    // Phase 2: usage terms. No network.
    let interactive = io.stdin_is_terminal && io.stderr_is_terminal && !sources.uses_stdin;
    let terms_request = TermsRequest {
        already_accepted,
        accept_flag: cli.accept_terms,
        dry_run: cli.dry_run,
        interactive,
        config_file: &config_file,
    };
    check_terms(&terms_request, io)?;
    if already_accepted && reminder_every_launch && !cli.quiet {
        write_line(io.stderr, format_args!("{TERMS_REMINDER}"));
    }
    if sources.is_empty() {
        // `--accept-terms` given alone.
        return Ok(ExitStatus::Success);
    }

    // Phase 3: engine preflight. No network.
    let report = inspect(Some(&locations.data_dir), env_var);
    let engine =
        preflight(&report, &Requirements::for_settings(&settings)).map_err(|error| Failure {
            status: ExitStatus::Engine,
            message: format!("{error}. Run grab --doctor."),
        })?;

    let options = DownloadOptions {
        cli: &cli,
        settings: &settings,
        data_dir: &locations.data_dir,
    };
    download(&options, engine, sources.items, io)
}

struct DownloadOptions<'a> {
    cli: &'a Cli,
    settings: &'a Settings,
    data_dir: &'a Path,
}

/// Phases 4–6: resolve, check the item count for `--trim`, then download.
fn download(
    options: &DownloadOptions<'_>,
    engine: Engine,
    sources: Vec<SourceItem>,
    io: &mut Io<'_>,
) -> Result<ExitStatus, Failure> {
    let cli = options.cli;
    let settings = options.settings;
    let started = Instant::now();
    let cancel = io.cancel;
    let extractor = YtDlp::new(engine.clone(), settings.retries, env_var);
    let live = io.stderr_is_live.then_some(LiveOptions {
        color: !cli.no_color && !io.no_color_env,
        width: stderr_width,
    });
    let renderer = LineRenderer::new(
        &mut *io.stderr,
        RenderOptions {
            quiet: cli.quiet,
            verbose: cli.verbose,
            dry_run: cli.dry_run,
            live,
        },
    );
    let json = cli.json.then(|| JsonLines::new(&mut *io.stdout));
    let both;
    let sink: &dyn EventSink = match &json {
        Some(json) => {
            both = Both(&renderer, json);
            &both
        }
        None => &renderer,
    };

    // Phase 4: resolution. Warnings go to stderr as they are found.
    let resolve_options = ResolveOptions {
        items: cli.items.as_ref(),
        jobs: settings.jobs,
        cancel,
    };
    let queue = resolve_sources(&extractor, &sources, &resolve_options, &mut |warning| {
        renderer.warning(&warning);
    });

    // Phase 5: item-dependent checks.
    check_trim_count(&queue, cli.trim.as_ref()).map_err(usage_error)?;

    // Phase 6.
    let run_options = RunOptions {
        settings,
        trim: cli.trim.as_ref(),
        dry_run: cli.dry_run,
        data_dir: options.data_dir,
        engine: &engine,
        read_env: env_var,
        cancel,
        started,
    };
    // Resolution emits no events, so JSON lines start only here, after the
    // phase 5 check (spec §3.5: nothing is written when it fails).
    let summary = execute(&extractor, queue, &run_options, sink);
    Ok(exit_status(&summary, cancel))
}

/// Spec §11.1. Every check runs and is reported, so a bad config never hides
/// the engine and folder results.
fn run_doctor(cli: &Cli, locations: &Locations, io: &mut Io<'_>) -> ExitStatus {
    let mut doctor = DoctorReport::default();
    doctor.add_engine(&inspect(Some(&locations.data_dir), env_var));
    let (config_file, config_source) = match &cli.config {
        Some(path) => (path.as_path(), ConfigSource::Explicit(path)),
        None => (
            locations.config_file.as_path(),
            ConfigSource::Default(&locations.config_file),
        ),
    };
    let file_values = match load_config(config_source, &locations.home) {
        Ok(loaded) => {
            doctor.add_config_valid(config_file);
            loaded
                .warnings
                .iter()
                .for_each(|warning| doctor.add_config_warning(warning));
            Some(loaded.values)
        }
        Err(error) => {
            doctor.add_config_invalid(&error);
            None
        }
    };
    // Without a valid config the terms status is unknown, and the folders
    // checked are the defaults.
    let terms_accepted = file_values
        .as_ref()
        .map(|values| terms::is_accepted(values.terms_accepted_version));
    match Settings::resolve(cli.overrides(), file_values.unwrap_or_default(), locations) {
        Ok(settings) => doctor.add_download_folders(&settings.video_dir, &settings.audio_dir),
        Err(error) => doctor.add_config_invalid(&error),
    }
    if let Some(accepted) = terms_accepted {
        doctor.add_terms(accepted);
    }
    for line in doctor.lines() {
        let mark = match line.status {
            CheckStatus::Ok => '✓',
            CheckStatus::Warn => '!',
            CheckStatus::Fail => '✗',
        };
        write_line(io.stderr, format_args!("{mark} {}", line.text));
    }
    doctor.exit_status()
}

/// The process environment, read only where engine lookup needs it.
fn stderr_width() -> Option<usize> {
    terminal_size::terminal_size_of(std::io::stderr()).map(|(width, _)| usize::from(width.0))
}

fn env_var(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name)
}

/// Spec §11.3: yt-dlp only, from its official releases, signature checked.
fn run_update_engine(locations: &Locations, io: &mut Io<'_>) -> Result<ExitStatus, Failure> {
    let engine_failure = |error: UpdateError| Failure {
        status: ExitStatus::Engine,
        message: format!("could not update yt-dlp: {error}"),
    };
    let build = current_folder_build().ok_or_else(|| engine_failure(UpdateError::NoBuild))?;
    let engine_dir = engine_dir(&locations.data_dir);
    let request = UpdateRequest {
        engine_dir: &engine_dir,
        build,
        public_key: YT_DLP_PUBLIC_KEY,
    };
    match update_yt_dlp(&GithubReleases::new(), &request, env_var).map_err(engine_failure)? {
        UpdateOutcome::Updated(tag) => {
            write_line(io.stderr, format_args!("yt-dlp updated to {tag}"))
        }
        UpdateOutcome::AlreadyLatest(tag) => {
            write_line(
                io.stderr,
                format_args!("yt-dlp is already the latest ({tag})"),
            );
        }
    }
    Ok(ExitStatus::Success)
}

fn check_meta_flags(cli: &Cli) -> Result<(), Failure> {
    let meta_count = [cli.doctor, cli.update_engine, cli.version]
        .into_iter()
        .filter(|given| *given)
        .count();
    if meta_count > 1 {
        return Err(usage_error(
            "choose one of --doctor, --update-engine, --help, --version",
        ));
    }
    for (given, flag) in [
        (cli.doctor, "--doctor"),
        (cli.update_engine, "--update-engine"),
    ] {
        if given && (!cli.sources.is_empty() || cli.has_download_options()) {
            return Err(usage_error(format_args!(
                "{flag} cannot be used with sources or download options"
            )));
        }
    }
    Ok(())
}

fn read_sources(arguments: &[String], io: &mut Io<'_>) -> Result<SourceList, Failure> {
    let mut sources = SourceList::default();
    for argument in arguments {
        match classify_positional(argument).map_err(usage_error)? {
            PositionalSource::Urls(urls) => {
                sources.items.extend(urls.into_iter().map(SourceItem::Url))
            }
            PositionalSource::LinkFile(path) => {
                let bytes = fs::read(&path).map_err(|error| {
                    usage_error(format_args!("cannot read {}: {error}", path.display()))
                })?;
                let origin = path.display().to_string();
                add_link_text(&mut sources, bytes, origin)?;
            }
            PositionalSource::Stdin => {
                if sources.uses_stdin {
                    return Err(usage_error("'-' may be given only once"));
                }
                if io.stdin_is_terminal {
                    return Err(usage_error("stdin is a terminal; pipe links into grab -"));
                }
                sources.uses_stdin = true;
                let mut bytes = Vec::new();
                io.stdin
                    .read_to_end(&mut bytes)
                    .map_err(|error| usage_error(format_args!("cannot read stdin: {error}")))?;
                add_link_text(&mut sources, bytes, "stdin".to_owned())?;
            }
        }
    }
    Ok(sources)
}

fn add_link_text(sources: &mut SourceList, bytes: Vec<u8>, origin: String) -> Result<(), Failure> {
    let text = decode_link_bytes(bytes, &origin).map_err(usage_error)?;
    for line in parse_link_text(&text) {
        sources.items.push(match line {
            LinkLine::Url(url) => SourceItem::Url(url),
            // copy: the line outlives the file text it was read from
            LinkLine::Invalid { line_number, text } => SourceItem::Invalid {
                origin: origin.clone(),
                line_number,
                text: text.to_owned(),
            },
        });
    }
    Ok(())
}

struct TermsRequest<'a> {
    already_accepted: bool,
    accept_flag: bool,
    dry_run: bool,
    interactive: bool,
    config_file: &'a Path,
}

/// Spec §9. During a dry run acceptance is not saved, because a dry run
/// writes nothing (spec §8.3).
fn check_terms(request: &TermsRequest<'_>, io: &mut Io<'_>) -> Result<(), Failure> {
    if request.accept_flag {
        save_acceptance(request)?;
        write_line(
            io.stderr,
            format_args!("usage terms accepted (version {TERMS_VERSION})"),
        );
        return Ok(());
    }
    if request.already_accepted {
        return Ok(());
    }
    if !request.interactive {
        return Err(Failure {
            status: ExitStatus::TermsNotAccepted,
            message:
                "usage terms not accepted. Run grab once in a terminal, or pass --accept-terms."
                    .to_owned(),
        });
    }
    write_line(io.stderr, format_args!("{TERMS_TEXT}"));
    let _ = write!(io.stderr, "{TERMS_PROMPT}");
    let _ = io.stderr.flush();
    let mut answer = String::new();
    // End of input reads as an empty answer, which is "no".
    let _ = io.stdin.read_line(&mut answer);
    if terms::is_yes(&answer) {
        save_acceptance(request)
    } else {
        Err(Failure {
            status: ExitStatus::TermsNotAccepted,
            message: "usage terms not accepted.".to_owned(),
        })
    }
}

fn save_acceptance(request: &TermsRequest<'_>) -> Result<(), Failure> {
    if request.dry_run {
        return Ok(());
    }
    terms::record_acceptance(request.config_file).map_err(usage_error)
}

fn write_line(stderr: &mut dyn Write, text: std::fmt::Arguments<'_>) {
    // A closed stderr must not turn into a different exit code.
    let _ = writeln!(stderr, "{text}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn run_terms(request: &TermsRequest<'_>, input: &str) -> (Result<(), Failure>, String) {
        let mut stdin = Cursor::new(input.as_bytes().to_vec());
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let cancel = CancelFlag::new();
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
            stdin_is_terminal: true,
            stderr_is_terminal: true,
            stderr_is_live: false,
            no_color_env: false,
            cancel: &cancel,
        };
        let result = check_terms(request, &mut io);
        (result, String::from_utf8(stderr).unwrap())
    }

    #[test]
    fn interactive_yes_saves_acceptance() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("config.toml");
        let request = TermsRequest {
            already_accepted: false,
            accept_flag: false,
            dry_run: false,
            interactive: true,
            config_file: &config_file,
        };
        let (result, stderr) = run_terms(&request, "yes\n");
        assert!(result.is_ok());
        assert!(stderr.contains("Before you grab"));
        assert!(stderr.contains("Continue? [y/N]"));
        assert!(
            fs::read_to_string(&config_file)
                .unwrap()
                .contains("terms_accepted_version = 1")
        );
    }

    #[test]
    fn interactive_no_or_eof_exits_4() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("config.toml");
        let request = TermsRequest {
            already_accepted: false,
            accept_flag: false,
            dry_run: false,
            interactive: true,
            config_file: &config_file,
        };
        for input in ["n\n", ""] {
            let (result, _) = run_terms(&request, input);
            assert_eq!(result.unwrap_err().status, ExitStatus::TermsNotAccepted);
        }
        assert!(!config_file.exists());
    }

    #[test]
    fn dry_run_acceptance_is_not_saved() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("config.toml");
        let request = TermsRequest {
            already_accepted: false,
            accept_flag: false,
            dry_run: true,
            interactive: true,
            config_file: &config_file,
        };
        let (result, _) = run_terms(&request, "y\n");
        assert!(result.is_ok());
        assert!(!config_file.exists());
    }
}

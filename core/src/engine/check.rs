//! Inspecting the engine bundle: where each part is, which version it
//! reports and what ffmpeg can do; then the phase 3 preflight (spec §11.2).

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use thiserror::Error;

use super::EnginePart;
use super::caps::{Capability, Requirements, listing_has};
use super::command::{isolated_command, run_probe};
use super::locate::{engine_dir, locate};
use super::version::{Support, Version, minimum, parse_version, support};

/// Longest a single probe (`--version`, an ffmpeg listing) may run.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Why a part cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartProblem {
    NotFound,
    DoesNotRun(String),
    NoVersionLine,
    TooOld { found: Version },
}

impl PartProblem {
    pub(super) fn describe(&self, part: EnginePart) -> String {
        match self {
            Self::NotFound => "not found".to_owned(),
            Self::DoesNotRun(reason) => format!("does not run: {reason}"),
            Self::NoVersionLine => "printed no version".to_owned(),
            Self::TooOld { found } => {
                format!("is version {found}; {} or newer is needed", minimum(part))
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct PartStatus {
    pub part: EnginePart,
    pub path: Option<PathBuf>,
    pub version: Result<Version, PartProblem>,
}

/// Everything known about the engine bundle on this machine.
#[derive(Debug, Clone)]
pub struct EngineReport {
    parts: Vec<PartStatus>,
    /// ffmpeg capabilities found; empty when ffmpeg is unusable.
    pub capabilities: Vec<Capability>,
}

impl EngineReport {
    pub fn part(&self, part: EnginePart) -> &PartStatus {
        // `inspect` stores one status per part in `EnginePart::ALL` order.
        &self.parts[part.index()]
    }

    pub fn parts(&self) -> &[PartStatus] {
        &self.parts
    }
}

/// Paths of a bundle that passed preflight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine {
    pub yt_dlp: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub deno: PathBuf,
}

/// Preflight failure; displays as `<part> <problem>`.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{} {}", .part.name(), .problem)]
pub struct PreflightError {
    pub part: EnginePart,
    pub problem: String,
}

/// Locates and probes every part. Runs only local programs; no network.
/// Without a data directory only `PATH` is searched.
pub fn inspect(
    data_dir: Option<&Path>,
    read_env: impl Fn(&str) -> Option<OsString> + Copy,
) -> EngineReport {
    let bundle = data_dir.map(engine_dir);
    let path_var = read_env("PATH");
    let parts: Vec<PartStatus> = EnginePart::ALL
        .into_iter()
        .map(|part| {
            let path = locate(part, bundle.as_deref(), path_var.as_deref());
            let version = path.as_deref().map_or(Err(PartProblem::NotFound), |path| {
                probe_version(part, path, read_env)
            });
            PartStatus {
                part,
                path,
                version,
            }
        })
        .collect();
    let ffmpeg = &parts[EnginePart::Ffmpeg.index()];
    let capabilities = match (&ffmpeg.path, &ffmpeg.version) {
        (Some(path), Ok(_)) => probe_capabilities(path, read_env),
        _ => Vec::new(),
    };
    EngineReport {
        parts,
        capabilities,
    }
}

/// Phase 3: every part usable and every needed capability present.
pub fn preflight(report: &EngineReport, needs: &Requirements) -> Result<Engine, PreflightError> {
    let path_of = |part: EnginePart| -> Result<PathBuf, PreflightError> {
        let status = report.part(part);
        match (&status.path, &status.version) {
            (Some(path), Ok(_)) => Ok(path.clone()),
            (_, Err(problem)) => Err(PreflightError {
                part,
                problem: problem.describe(part),
            }),
            (None, Ok(_)) => Err(PreflightError {
                part,
                problem: PartProblem::NotFound.describe(part),
            }),
        }
    };
    let engine = Engine {
        yt_dlp: path_of(EnginePart::YtDlp)?,
        ffmpeg: path_of(EnginePart::Ffmpeg)?,
        ffprobe: path_of(EnginePart::Ffprobe)?,
        deno: path_of(EnginePart::Deno)?,
    };
    match needs
        .capabilities
        .iter()
        .find(|needed| !report.capabilities.contains(needed))
    {
        Some(missing) => Err(PreflightError {
            part: EnginePart::Ffmpeg,
            problem: format!("lacks the {missing}"),
        }),
        None => Ok(engine),
    }
}

/// `yt-dlp <v> · ffmpeg <v> · deno <v>` for `--version` (spec §11.1).
pub fn version_line(report: &EngineReport) -> String {
    [EnginePart::YtDlp, EnginePart::Ffmpeg, EnginePart::Deno]
        .into_iter()
        .map(|part| VersionShown(part, report.part(part)).to_string())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A part's name and version, or `not found` when no version is known.
struct VersionShown<'a>(EnginePart, &'a PartStatus);

impl fmt::Display for VersionShown<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.1.version {
            Ok(version) | Err(PartProblem::TooOld { found: version }) => {
                write!(formatter, "{} {version}", self.0.name())
            }
            Err(_) => write!(formatter, "{} not found", self.0.name()),
        }
    }
}

pub(super) fn version_arguments(part: EnginePart) -> &'static [&'static str] {
    match part {
        EnginePart::YtDlp => &["--ignore-config", "--version"],
        EnginePart::Ffmpeg | EnginePart::Ffprobe => &["-version"],
        EnginePart::Deno => &["--version"],
    }
}

fn probe_version(
    part: EnginePart,
    path: &Path,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Result<Version, PartProblem> {
    let mut command = isolated_command(path, read_env);
    command.args(version_arguments(part));
    let output = run_probe(command, PROBE_TIMEOUT)
        .map_err(|error| PartProblem::DoesNotRun(error.to_string()))?;
    let version = parse_version(part, &output.stdout).ok_or(PartProblem::NoVersionLine)?;
    match support(part, &version) {
        Support::TooOld => Err(PartProblem::TooOld { found: version }),
        Support::Supported | Support::Unknown => Ok(version),
    }
}

/// Capabilities found in ffmpeg's listings. A listing that cannot be read
/// contributes nothing, so its capabilities count as missing.
fn probe_capabilities(
    ffmpeg: &Path,
    read_env: impl Fn(&str) -> Option<OsString> + Copy,
) -> Vec<Capability> {
    let mut found = Vec::new();
    for listing in super::caps::Listing::ALL {
        let mut command = isolated_command(ffmpeg, read_env);
        command.args(["-hide_banner", listing.flag()]);
        let Ok(output) = run_probe(command, PROBE_TIMEOUT) else {
            continue;
        };
        found.extend(Capability::ALL.into_iter().filter(|capability| {
            capability.listing() == listing && listing_has(&output.stdout, capability.ffmpeg_name())
        }));
    }
    found
}

#[cfg(all(test, unix))]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::{EngineReport, inspect, preflight, version_line};
    use crate::engine::EnginePart;
    use crate::engine::caps::{Capability, Requirements};
    use crate::engine::fake::FakeEngine;

    fn no_path(_: &str) -> Option<OsString> {
        None
    }

    fn report_for(engine: &FakeEngine<'_>) -> (tempfile::TempDir, EngineReport) {
        let data = tempfile::tempdir().unwrap();
        engine.install(&data.path().join("engine")).unwrap();
        let report = inspect(Some(data.path()), no_path);
        (data, report)
    }

    fn mp4_needs() -> Requirements {
        Requirements {
            capabilities: vec![Capability::AacEncoder, Capability::Mp4Muxer],
        }
    }

    #[test]
    fn a_complete_engine_passes_preflight() {
        let (data, report) = report_for(&FakeEngine::good());
        let engine = preflight(&report, &Requirements::all()).unwrap();
        assert_eq!(engine.ffmpeg, data.path().join("engine").join("ffmpeg"));
        assert_eq!(engine.deno, data.path().join("engine").join("deno"));
    }

    #[test]
    fn a_missing_part_is_named() {
        let mut fake = FakeEngine::good();
        fake.versions[3] = None;
        let (_data, report) = report_for(&fake);
        assert_eq!(
            preflight(&report, &mp4_needs()).unwrap_err().to_string(),
            "deno not found"
        );
    }

    #[test]
    fn an_old_part_names_both_versions() {
        let mut fake = FakeEngine::good();
        fake.versions[1] = Some("ffmpeg version 5.1.6 Copyright");
        let (_data, report) = report_for(&fake);
        assert_eq!(
            preflight(&report, &mp4_needs()).unwrap_err().to_string(),
            "ffmpeg is version 5.1.6; 6.0 or newer is needed"
        );
    }

    #[test]
    fn a_part_that_fails_to_run_shows_its_error() {
        let fake = FakeEngine {
            failing: Some(EnginePart::YtDlp),
            ..FakeEngine::good()
        };
        let (_data, report) = report_for(&fake);
        assert_eq!(
            preflight(&report, &mp4_needs()).unwrap_err().to_string(),
            "yt-dlp does not run: exited with status 1: error: cannot load library"
        );
    }

    #[test]
    fn a_missing_capability_fails_only_when_needed() {
        let fake = FakeEngine {
            lacking: &[Capability::LoudnormFilter],
            ..FakeEngine::good()
        };
        let (_data, report) = report_for(&fake);
        assert!(preflight(&report, &mp4_needs()).is_ok());
        let mp3_normalized = Requirements {
            capabilities: vec![Capability::Mp3Encoder, Capability::LoudnormFilter],
        };
        assert_eq!(
            preflight(&report, &mp3_normalized).unwrap_err().to_string(),
            "ffmpeg lacks the loudnorm filter"
        );
    }

    #[test]
    fn version_line_lists_three_parts_and_missing_ones() {
        let (_data, report) = report_for(&FakeEngine::good());
        assert_eq!(
            version_line(&report),
            "yt-dlp 2026.12.06 · ffmpeg 7.1 · deno 2.3.1"
        );
        let empty = tempfile::tempdir().unwrap();
        let report = inspect(Some(empty.path()), no_path);
        assert_eq!(
            version_line(&report),
            "yt-dlp not found · ffmpeg not found · deno not found"
        );
    }

    #[test]
    fn parts_on_path_are_found_when_not_bundled() {
        let bin = tempfile::tempdir().unwrap();
        FakeEngine::good().install(bin.path()).unwrap();
        let data = tempfile::tempdir().unwrap();
        let path = OsString::from(bin.path());
        let report = inspect(Some(data.path()), |name| {
            (name == "PATH").then(|| path.clone())
        });
        assert_eq!(
            report.part(EnginePart::Ffprobe).path.as_deref(),
            Some(bin.path().join("ffprobe").as_path())
        );
        assert!(Path::new(&report.part(EnginePart::Ffprobe).path.clone().unwrap()).exists());
    }
}

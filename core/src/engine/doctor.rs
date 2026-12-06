//! `grab --doctor` (spec §11.1): every engine, config, folder and terms
//! check, one line each. Front-ends only print the lines and exit with
//! [`DoctorReport::exit_status`].

use std::fmt::{self, Display};
use std::io;
use std::path::Path;

use super::EnginePart;
use super::caps::Capability;
use super::check::{EngineReport, PartProblem};
use super::version::{Support, support};
use crate::exit::ExitStatus;
use crate::terms::TERMS_VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Ok,
    /// Reported, but does not change the exit status.
    Warn,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorLine {
    pub status: CheckStatus,
    pub text: String,
}

/// Lines in check order, plus the two facts the exit status depends on.
#[derive(Debug, Default)]
pub struct DoctorReport {
    lines: Vec<DoctorLine>,
    config_invalid: bool,
    engine_failed: bool,
}

/// State of a download folder that passed [`check_writable_dir`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderState {
    Exists,
    /// Missing, but its nearest existing parent is a writable folder.
    CanBeCreated,
}

impl DoctorReport {
    pub fn lines(&self) -> &[DoctorLine] {
        &self.lines
    }

    /// Spec §11.1: 2 if the config is invalid, else 3 if any engine check
    /// failed, else 0. Warnings never change it.
    pub fn exit_status(&self) -> ExitStatus {
        match (self.config_invalid, self.engine_failed) {
            (true, _) => ExitStatus::Usage,
            (false, true) => ExitStatus::Engine,
            (false, false) => ExitStatus::Success,
        }
    }

    /// One line per part, then one per ffmpeg capability while ffmpeg runs.
    pub fn add_engine(&mut self, report: &EngineReport) {
        for status in report.parts() {
            let part = status.part;
            match &status.version {
                Ok(version) => {
                    let place = status.path.as_deref().map(Path::display);
                    let place = PlaceSuffix(place);
                    match support(part, version) {
                        Support::Unknown => self.warn(format_args!(
                            "{} {version} reports a version grab cannot compare{place}",
                            part.name()
                        )),
                        Support::Supported | Support::TooOld => {
                            self.ok(format_args!("{} {version}{place}", part.name()));
                        }
                    }
                }
                Err(problem) => self.engine_fail(part, problem),
            }
        }
        if report.part(EnginePart::Ffmpeg).version.is_ok() {
            for capability in Capability::ALL {
                if report.capabilities.contains(&capability) {
                    self.ok(format_args!("ffmpeg has the {capability}"));
                } else {
                    self.engine_failed = true;
                    self.fail(format_args!("ffmpeg lacks the {capability}"));
                }
            }
        }
    }

    pub fn add_config_valid(&mut self, config_file: &Path) {
        if config_file.is_file() {
            self.ok(format_args!("config {} is valid", config_file.display()));
        } else {
            self.ok(format_args!(
                "no config at {}; defaults are used",
                config_file.display()
            ));
        }
    }

    /// An unknown key or similar note from loading the config.
    pub fn add_config_warning(&mut self, warning: &str) {
        self.warn(format_args!("{warning}"));
    }

    pub fn add_config_invalid(&mut self, error: &dyn Display) {
        self.config_invalid = true;
        self.fail(format_args!("{error}"));
    }

    /// One line for both kinds when video and audio share a folder.
    pub fn add_download_folders(&mut self, video_dir: &Path, audio_dir: &Path) {
        if video_dir == audio_dir {
            self.add_folder("download folder", video_dir);
        } else {
            self.add_folder("video folder", video_dir);
            self.add_folder("audio folder", audio_dir);
        }
    }

    pub fn add_terms(&mut self, accepted: bool) {
        if accepted {
            self.ok(format_args!(
                "usage terms accepted (version {TERMS_VERSION})"
            ));
        } else {
            self.warn(format_args!(
                "usage terms not accepted; run grab once in a terminal, or pass --accept-terms"
            ));
        }
    }

    fn add_folder(&mut self, label: &str, folder: &Path) {
        let shown = folder.display();
        match check_writable_dir(folder) {
            Ok(FolderState::Exists) => self.ok(format_args!("{label} {shown} is writable")),
            Ok(FolderState::CanBeCreated) => {
                self.ok(format_args!("{label} {shown} can be created"));
            }
            // Spec §11.1 ties the exit status to config and engine only, so a
            // folder problem is a warning.
            Err(problem) => self.warn(format_args!("{label} {shown}: {problem}")),
        }
    }

    fn engine_fail(&mut self, part: EnginePart, problem: &PartProblem) {
        self.engine_failed = true;
        self.fail(format_args!("{} {}", part.name(), problem.describe(part)));
    }

    fn ok(&mut self, text: fmt::Arguments<'_>) {
        self.push(CheckStatus::Ok, text);
    }

    fn warn(&mut self, text: fmt::Arguments<'_>) {
        self.push(CheckStatus::Warn, text);
    }

    fn fail(&mut self, text: fmt::Arguments<'_>) {
        self.push(CheckStatus::Fail, text);
    }

    fn push(&mut self, status: CheckStatus, text: fmt::Arguments<'_>) {
        // copy: cold path, each line is formatted once and kept for printing
        self.lines.push(DoctorLine {
            status,
            text: text.to_string(),
        });
    }
}

/// ` (<path>)` after a part's version, or nothing without a path.
struct PlaceSuffix<'a>(Option<std::path::Display<'a>>);

impl Display for PlaceSuffix<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(path) => write!(formatter, " ({path})"),
            None => Ok(()),
        }
    }
}

/// Whether grab can write files into `folder`: the folder itself, or its
/// nearest existing parent when it does not exist yet. Writing is tested by
/// creating and removing a temporary file, because permission bits alone
/// miss ACLs, read-only mounts and Windows attributes.
pub fn check_writable_dir(folder: &Path) -> Result<FolderState, String> {
    let Some(existing) = folder.ancestors().find(|candidate| candidate.exists()) else {
        return Err("no existing parent folder".to_owned());
    };
    if !existing.is_dir() {
        return Err(format!("{} is not a folder", existing.display()));
    }
    // The temporary file is removed when the handle drops.
    tempfile::NamedTempFile::new_in(existing)
        .map_err(|error: io::Error| format!("cannot write to {}: {error}", existing.display()))?;
    Ok(if existing == folder {
        FolderState::Exists
    } else {
        FolderState::CanBeCreated
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{CheckStatus, DoctorReport, FolderState, check_writable_dir};
    use crate::exit::ExitStatus;

    #[test]
    fn an_existing_folder_is_writable() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(check_writable_dir(folder.path()), Ok(FolderState::Exists));
    }

    #[test]
    fn a_missing_folder_under_a_writable_parent_can_be_created() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("a").join("b");
        assert_eq!(check_writable_dir(&missing), Ok(FolderState::CanBeCreated));
        assert!(!missing.exists());
    }

    #[test]
    fn a_file_in_the_way_is_reported() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("file");
        fs::write(&file, "").unwrap();
        let error = check_writable_dir(&file.join("inner")).unwrap_err();
        assert!(error.ends_with("is not a folder"), "{error}");
    }

    #[test]
    #[cfg(unix)]
    fn a_read_only_parent_is_reported() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let locked = folder.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        // Root writes through permission bits; nothing to test then.
        let root = fs::write(locked.join("probe"), "").is_ok();
        let result = check_writable_dir(&locked.join("new"));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if !root {
            assert!(result.unwrap_err().starts_with("cannot write to"));
        }
    }

    #[test]
    fn exit_status_prefers_config_over_engine() {
        let mut report = DoctorReport {
            engine_failed: true,
            ..DoctorReport::default()
        };
        assert_eq!(report.exit_status(), ExitStatus::Engine);
        report.add_config_invalid(&"config key 'jobs': must be 1 to 8");
        assert_eq!(report.exit_status(), ExitStatus::Usage);
        assert_eq!(report.lines()[0].status, CheckStatus::Fail);
    }

    #[test]
    fn unaccepted_terms_only_warn() {
        let mut report = DoctorReport::default();
        report.add_terms(false);
        assert_eq!(report.lines()[0].status, CheckStatus::Warn);
        assert_eq!(report.exit_status(), ExitStatus::Success);
    }

    #[test]
    fn shared_folders_get_one_line() {
        let folder = tempfile::tempdir().unwrap();
        let mut report = DoctorReport::default();
        report.add_download_folders(folder.path(), folder.path());
        assert_eq!(report.lines().len(), 1);
        assert!(report.lines()[0].text.starts_with("download folder "));
    }

    #[cfg(unix)]
    mod with_fake_engine {
        use std::ffi::OsString;

        use super::super::{CheckStatus, DoctorReport};
        use crate::engine::caps::Capability;
        use crate::engine::check::inspect;
        use crate::engine::fake::FakeEngine;
        use crate::exit::ExitStatus;

        fn no_path(_: &str) -> Option<OsString> {
            None
        }

        fn doctor_for(engine: &FakeEngine<'_>) -> DoctorReport {
            let data = tempfile::tempdir().unwrap();
            engine.install(&data.path().join("engine")).unwrap();
            let mut report = DoctorReport::default();
            report.add_engine(&inspect(Some(data.path()), no_path));
            report
        }

        fn texts(report: &DoctorReport, status: CheckStatus) -> Vec<&str> {
            report
                .lines()
                .iter()
                .filter(|line| line.status == status)
                .map(|line| line.text.as_str())
                .collect()
        }

        #[test]
        fn a_good_engine_has_only_ok_lines() {
            let report = doctor_for(&FakeEngine::good());
            assert_eq!(report.lines().len(), 4 + Capability::ALL.len());
            assert!(texts(&report, CheckStatus::Ok)[0].starts_with("yt-dlp 2026.12.06 ("));
            assert_eq!(report.exit_status(), ExitStatus::Success);
        }

        #[test]
        fn a_missing_part_fails_with_exit_3() {
            let mut fake = FakeEngine::good();
            fake.versions[3] = None;
            let report = doctor_for(&fake);
            assert_eq!(texts(&report, CheckStatus::Fail), ["deno not found"]);
            assert_eq!(report.exit_status(), ExitStatus::Engine);
        }

        #[test]
        fn a_lacking_capability_fails() {
            let fake = FakeEngine {
                lacking: &[Capability::LoudnormFilter],
                ..FakeEngine::good()
            };
            let report = doctor_for(&fake);
            assert_eq!(
                texts(&report, CheckStatus::Fail),
                ["ffmpeg lacks the loudnorm filter"]
            );
        }

        #[test]
        fn an_unparsable_ffmpeg_version_only_warns() {
            let mut fake = FakeEngine::good();
            fake.versions[1] = Some("ffmpeg version N-118000-g1234abcd Copyright");
            let report = doctor_for(&fake);
            let warnings = texts(&report, CheckStatus::Warn);
            assert_eq!(warnings.len(), 1);
            assert!(
                warnings[0].starts_with("ffmpeg N-118000-g1234abcd reports a version"),
                "{warnings:?}"
            );
            assert_eq!(report.exit_status(), ExitStatus::Success);
        }
    }
}

//! Installing a yt-dlp update into the data directory's `engine/` folder
//! (spec §11.3). The previous binary stays in place until the new one has
//! passed every check, and is then replaced in one rename.

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::EnginePart;
use super::check::version_arguments;
use super::command::{isolated_command, run_probe};
use super::update::{
    ReleaseSource, SIGNATURE_ASSET, SUMS_ASSET, UpdateError, sha256_hex, sum_for, verify_signature,
};
use super::version::parse_version;

/// Lock file inside `engine/` that keeps updates one at a time.
const LOCK_FILE: &str = ".update.lock";

/// The first run of a standalone yt-dlp build unpacks itself, which is
/// slower than a normal version probe.
const NEW_BINARY_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    Updated(String),
    AlreadyLatest(String),
}

/// What to install and where.
pub struct UpdateRequest<'a> {
    /// The data directory's `engine/` folder.
    pub engine_dir: &'a Path,
    /// Release asset for this machine, from `current_asset_name`.
    pub asset: &'static str,
    /// Armored OpenPGP key the checksum list must be signed with.
    pub public_key: &'a str,
}

/// Updates `engine/yt-dlp` to the newest release. Any failure leaves the
/// installed binary as it was.
pub fn update_yt_dlp(
    source: &dyn ReleaseSource,
    request: &UpdateRequest<'_>,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Result<UpdateOutcome, UpdateError> {
    fs::create_dir_all(request.engine_dir)?;
    let _lock = take_lock(request.engine_dir)?;

    let release = source.latest()?;
    let sums = source.download(release.asset_url(SUMS_ASSET)?)?;
    let signature = source.download(release.asset_url(SIGNATURE_ASSET)?)?;
    verify_signature(request.public_key, &sums, &signature)?;
    let sums_text = std::str::from_utf8(&sums)
        .map_err(|_| UpdateError::Signature("the checksum list is not text".to_owned()))?;
    let expected =
        sum_for(sums_text, request.asset).ok_or(UpdateError::NotListed(request.asset))?;

    let target = installed_path(request.engine_dir);
    if installed_hash(&target).is_some_and(|hash| hash.eq_ignore_ascii_case(expected)) {
        return Ok(UpdateOutcome::AlreadyLatest(release.tag));
    }

    let binary = source.download(release.asset_url(request.asset)?)?;
    if !sha256_hex(&binary).eq_ignore_ascii_case(expected) {
        return Err(UpdateError::HashMismatch(request.asset));
    }
    let staged = stage_executable(request.engine_dir, &binary)?;
    check_reported_version(&staged, &release.tag, read_env)?;
    staged
        .persist(&target)
        .map_err(|error| UpdateError::Io(error.error))?;
    Ok(UpdateOutcome::Updated(release.tag))
}

/// An exclusive lock held until the returned file drops.
fn take_lock(engine_dir: &Path) -> Result<File, UpdateError> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(engine_dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(UpdateError::Busy),
        Err(TryLockError::Error(error)) => Err(UpdateError::Io(error)),
    }
}

/// SHA-256 of the installed binary; `None` when there is none to read, which
/// counts as "not the latest".
fn installed_hash(target: &Path) -> Option<String> {
    fs::read(target).ok().map(|bytes| sha256_hex(&bytes))
}

/// Writes the new binary next to the target, so the final rename stays on
/// one file system. The write handle is closed before the file runs:
/// Linux refuses to execute a file that is open for writing.
fn stage_executable(engine_dir: &Path, binary: &[u8]) -> Result<tempfile::TempPath, UpdateError> {
    let mut staged = tempfile::Builder::new()
        .prefix(".yt-dlp-new-")
        .tempfile_in(engine_dir)?;
    staged.write_all(binary)?;
    staged.as_file().sync_all()?;
    let staged = staged.into_temp_path();
    make_executable(&staged)?;
    Ok(staged)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> io::Result<()> {
    // Windows runs any `.exe`; there is no mode bit to set.
    Ok(())
}

fn check_reported_version(
    staged: &Path,
    tag: &str,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Result<(), UpdateError> {
    let mut command = isolated_command(staged, read_env);
    command.args(version_arguments(EnginePart::YtDlp));
    let output = run_probe(command, NEW_BINARY_TIMEOUT)
        .map_err(|error| UpdateError::NewBinaryFails(error.to_string()))?;
    let found = parse_version(EnginePart::YtDlp, &output.stdout)
        .map(|version| version.to_string())
        .unwrap_or_else(|| "nothing".to_owned());
    if found == tag {
        Ok(())
    } else {
        Err(UpdateError::WrongVersion {
            // copy: cold error path
            expected: tag.to_owned(),
            found,
        })
    }
}

/// Where `update_yt_dlp` installs yt-dlp for a data directory.
pub fn installed_path(engine_dir: &Path) -> PathBuf {
    engine_dir.join(EnginePart::YtDlp.file_name())
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs::{self, File};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::{LOCK_FILE, UpdateOutcome, UpdateRequest, installed_path, update_yt_dlp};
    use crate::engine::update::test_key::TestKey;
    use crate::engine::update::{
        Release, ReleaseAsset, ReleaseSource, SIGNATURE_ASSET, SUMS_ASSET, UpdateError, sha256_hex,
    };

    const TAG: &str = "2026.12.06";
    const ASSET: &str = "yt-dlp_test";

    fn script(version: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho {version}\n").into_bytes()
    }

    /// A release served from memory, signed with a test key.
    struct FakeSource {
        release: Release,
        files: HashMap<String, Vec<u8>>,
        binary_downloads: Cell<usize>,
    }

    impl FakeSource {
        fn new(key: &TestKey, binary: Vec<u8>, listed_hash: &str) -> Self {
            let sums = format!("{listed_hash}  {ASSET}\n").into_bytes();
            let signature = key.sign(&sums);
            let files: HashMap<String, Vec<u8>> = [
                (ASSET, binary),
                (SUMS_ASSET, sums),
                (SIGNATURE_ASSET, signature),
            ]
            .into_iter()
            .map(|(name, bytes)| (format!("fake://{name}"), bytes))
            .collect();
            let assets = files
                .keys()
                .map(|url| ReleaseAsset {
                    name: url.trim_start_matches("fake://").to_owned(),
                    url: url.clone(),
                })
                .collect();
            Self {
                release: Release {
                    tag: TAG.to_owned(),
                    assets,
                },
                files,
                binary_downloads: Cell::new(0),
            }
        }

        fn honest(key: &TestKey, binary: Vec<u8>) -> Self {
            let hash = sha256_hex(&binary);
            Self::new(key, binary, &hash)
        }
    }

    impl ReleaseSource for FakeSource {
        fn latest(&self) -> Result<Release, UpdateError> {
            Ok(self.release.clone())
        }

        fn download(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
            if url.ends_with(ASSET) {
                self.binary_downloads.set(self.binary_downloads.get() + 1);
            }
            Ok(self.files[url].clone())
        }
    }

    fn no_env(_: &str) -> Option<OsString> {
        None
    }

    fn run(
        source: &FakeSource,
        key: &TestKey,
        engine_dir: &Path,
    ) -> Result<UpdateOutcome, UpdateError> {
        let public_key = key.public_armored();
        let request = UpdateRequest {
            engine_dir,
            asset: ASSET,
            public_key: &public_key,
        };
        update_yt_dlp(source, &request, no_env)
    }

    /// Files in the engine folder other than the lock file.
    fn engine_files(engine_dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(engine_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != LOCK_FILE)
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_verified_release_is_installed_and_executable() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        let source = FakeSource::honest(&key, script(TAG));
        assert_eq!(
            run(&source, &key, &engine_dir).unwrap(),
            UpdateOutcome::Updated(TAG.to_owned())
        );
        let installed = installed_path(&engine_dir);
        assert_eq!(fs::read(&installed).unwrap(), script(TAG));
        assert_eq!(
            fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert_eq!(engine_files(&engine_dir), ["yt-dlp"]);
    }

    #[test]
    fn the_same_binary_is_already_latest_without_downloading_it() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::create_dir_all(&engine_dir).unwrap();
        fs::write(installed_path(&engine_dir), script(TAG)).unwrap();
        let source = FakeSource::honest(&key, script(TAG));
        assert_eq!(
            run(&source, &key, &engine_dir).unwrap(),
            UpdateOutcome::AlreadyLatest(TAG.to_owned())
        );
        assert_eq!(source.binary_downloads.get(), 0);
    }

    /// Runs a failing update over an installed old binary and checks the old
    /// one is still there and no staged file is left behind.
    fn assert_old_binary_kept(source: &FakeSource, key: &TestKey) -> UpdateError {
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::create_dir_all(&engine_dir).unwrap();
        fs::write(installed_path(&engine_dir), script("2026.01.01")).unwrap();
        let error = run(source, key, &engine_dir).unwrap_err();
        assert_eq!(
            fs::read(installed_path(&engine_dir)).unwrap(),
            script("2026.01.01")
        );
        assert_eq!(engine_files(&engine_dir), ["yt-dlp"]);
        error
    }

    #[test]
    fn a_signature_from_another_key_fails() {
        let signer = TestKey::generate();
        let trusted = TestKey::generate();
        let source = FakeSource::honest(&signer, script(TAG));
        let error = assert_old_binary_kept(&source, &trusted);
        assert!(matches!(error, UpdateError::Signature(_)), "{error}");
    }

    #[test]
    fn a_binary_that_does_not_match_its_checksum_fails() {
        let key = TestKey::generate();
        let listed = sha256_hex(b"something else");
        let source = FakeSource::new(&key, script(TAG), &listed);
        let error = assert_old_binary_kept(&source, &key);
        assert!(matches!(error, UpdateError::HashMismatch(ASSET)), "{error}");
    }

    #[test]
    fn a_binary_reporting_another_version_is_not_installed() {
        let key = TestKey::generate();
        let source = FakeSource::honest(&key, script("2025.01.01"));
        let error = assert_old_binary_kept(&source, &key);
        assert_eq!(
            error.to_string(),
            "the new yt-dlp reports version 2025.01.01, expected 2026.12.06"
        );
    }

    #[test]
    fn a_second_update_at_the_same_time_is_refused() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::create_dir_all(&engine_dir).unwrap();
        let held = File::create(engine_dir.join(LOCK_FILE)).unwrap();
        held.lock().unwrap();
        let source = FakeSource::honest(&key, script(TAG));
        let error = run(&source, &key, &engine_dir).unwrap_err();
        assert!(matches!(error, UpdateError::Busy), "{error}");
    }
}

//! Installing a yt-dlp update into the data directory's `engine/` folder
//! (spec §11.3). The previous install stays in place until the new one has
//! passed every check, and is then swapped in by rename.
//!
//! Most systems get a single file. macOS gets the folder build, a zip that
//! is unpacked into `engine/yt-dlp_macos/`; a `.source-sha256` file inside it
//! records which release asset it came from.

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::check::{YT_DLP_PROBE_TIMEOUT, version_arguments};
use super::command::{isolated_command, run_probe};
use super::update::{
    MACOS_FOLDER_ASSET, ReleaseSource, SIGNATURE_ASSET, SUMS_ASSET, UpdateError, sha256_hex,
    sum_for, verify_signature,
};
use super::version::parse_version;
use super::{EnginePart, YT_DLP_MACOS_EXECUTABLE, YT_DLP_MACOS_FOLDER};

/// Lock file inside `engine/` that keeps updates one at a time.
const LOCK_FILE: &str = ".update.lock";

/// File inside the macOS folder build holding the SHA-256 of the zip it was
/// unpacked from, so "already latest" can be decided without the zip.
pub const FOLDER_SOURCE_HASH_FILE: &str = ".source-sha256";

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

/// Updates yt-dlp in `engine/` to the newest release. Any failure leaves the
/// installed yt-dlp as it was.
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

    let is_folder = request.asset == MACOS_FOLDER_ASSET;
    if installed_hash(request.engine_dir, is_folder)
        .is_some_and(|hash| hash.eq_ignore_ascii_case(expected))
    {
        return Ok(UpdateOutcome::AlreadyLatest(release.tag));
    }

    let downloaded = source.download(release.asset_url(request.asset)?)?;
    if !sha256_hex(&downloaded).eq_ignore_ascii_case(expected) {
        return Err(UpdateError::HashMismatch(request.asset));
    }
    if is_folder {
        install_folder(
            request.engine_dir,
            &downloaded,
            expected,
            &release.tag,
            read_env,
        )?;
    } else {
        install_file(request.engine_dir, &downloaded, &release.tag, read_env)?;
    }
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

/// SHA-256 of the installed release asset; `None` when there is none to
/// read, which counts as "not the latest".
fn installed_hash(engine_dir: &Path, is_folder: bool) -> Option<String> {
    if is_folder {
        let recorded = engine_dir
            .join(YT_DLP_MACOS_FOLDER)
            .join(FOLDER_SOURCE_HASH_FILE);
        return fs::read_to_string(recorded)
            .ok()
            .map(|text| text.trim().to_owned());
    }
    fs::read(installed_path(engine_dir, false))
        .ok()
        .map(|bytes| sha256_hex(&bytes))
}

/// Writes the new binary next to the target, checks it, then renames it over
/// the old one, so the swap stays on one file system and is atomic.
fn install_file(
    engine_dir: &Path,
    binary: &[u8],
    tag: &str,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Result<(), UpdateError> {
    let staged = stage_executable(engine_dir, binary)?;
    check_reported_version(&staged, tag, read_env)?;
    staged
        .persist(installed_path(engine_dir, false))
        .map_err(|error| UpdateError::Io(error.error))?;
    Ok(())
}

/// The write handle is closed before the file runs: Linux refuses to execute
/// a file that is open for writing.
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

/// Unpacks the folder build next to the target, checks it, then swaps it in.
/// The first run of a newly unpacked folder build is slow while macOS scans
/// its libraries; checking it here pays that once, before it is in use, and
/// the scan result stays valid after the rename.
fn install_folder(
    engine_dir: &Path,
    zip: &[u8],
    zip_hash: &str,
    tag: &str,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Result<(), UpdateError> {
    let staging = tempfile::Builder::new()
        .prefix(".yt-dlp-new-")
        .tempdir_in(engine_dir)?;
    let archive = staging.path().join(MACOS_FOLDER_ASSET);
    fs::write(&archive, zip)?;
    let unpacked = staging.path().join(YT_DLP_MACOS_FOLDER);
    unpack_zip(&archive, &unpacked)?;
    fs::write(unpacked.join(FOLDER_SOURCE_HASH_FILE), zip_hash)?;
    check_reported_version(&staging.path().join(YT_DLP_MACOS_EXECUTABLE), tag, read_env)?;
    swap_in_folder(engine_dir, &unpacked)?;
    remove_single_file_build(engine_dir)?;
    Ok(())
}

/// Unpacks with the system's `ditto`, which every Mac has, so grab needs no
/// zip library for the one system that uses a zip. The archive's hash has
/// already matched yt-dlp's signed checksum list, so its entries come from
/// yt-dlp's own release.
fn unpack_zip(archive: &Path, destination: &Path) -> Result<(), UpdateError> {
    let status = Command::new("/usr/bin/ditto")
        .arg("-x")
        .arg("-k")
        .arg(archive)
        .arg(destination)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(UpdateError::NewBinaryFails(format!(
            "the downloaded {MACOS_FOLDER_ASSET} cannot be unpacked ({status})"
        )))
    }
}

/// Moves the current folder aside, moves the new one into place, and removes
/// the old one. Two renames, so a failure of the second puts the old folder
/// back.
fn swap_in_folder(engine_dir: &Path, unpacked: &Path) -> Result<(), UpdateError> {
    let target = engine_dir.join(YT_DLP_MACOS_FOLDER);
    let aside = tempfile::Builder::new()
        .prefix(".yt-dlp-old-")
        .tempdir_in(engine_dir)?;
    let old = aside.path().join(YT_DLP_MACOS_FOLDER);
    let had_old = match fs::rename(&target, &old) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if let Err(error) = fs::rename(unpacked, &target) {
        if had_old {
            // Best effort: the error that matters is the failed swap.
            let _ = fs::rename(&old, &target);
        }
        return Err(error.into());
    }
    // `aside` drops here and deletes the old folder.
    Ok(())
}

/// Removes `engine/yt-dlp`, the single-file build, once the folder build is
/// in place: lookup prefers the folder, so the file is never run again.
fn remove_single_file_build(engine_dir: &Path) -> io::Result<()> {
    match fs::remove_file(engine_dir.join("yt-dlp")) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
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
    let output = run_probe(command, YT_DLP_PROBE_TIMEOUT)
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

/// Where `update_yt_dlp` installs yt-dlp's executable for a data directory.
pub fn installed_path(engine_dir: &Path, is_folder: bool) -> PathBuf {
    engine_dir.join(if is_folder {
        YT_DLP_MACOS_EXECUTABLE
    } else {
        EnginePart::YtDlp.file_name()
    })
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
        asset: &'static str,
        release: Release,
        files: HashMap<String, Vec<u8>>,
        binary_downloads: Cell<usize>,
    }

    impl FakeSource {
        fn new(key: &TestKey, binary: Vec<u8>, listed_hash: &str) -> Self {
            Self::serving(key, ASSET, binary, listed_hash)
        }

        fn serving(key: &TestKey, asset: &'static str, binary: Vec<u8>, listed_hash: &str) -> Self {
            let sums = format!("{listed_hash}  {asset}\n").into_bytes();
            let signature = key.sign(&sums);
            let files: HashMap<String, Vec<u8>> = [
                (asset, binary),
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
                asset,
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
            if url.ends_with(self.asset) {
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
            asset: source.asset,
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
        let installed = installed_path(&engine_dir, false);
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
        fs::write(installed_path(&engine_dir, false), script(TAG)).unwrap();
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
        fs::write(installed_path(&engine_dir, false), script("2026.01.01")).unwrap();
        let error = run(source, key, &engine_dir).unwrap_err();
        assert_eq!(
            fs::read(installed_path(&engine_dir, false)).unwrap(),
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

    /// A zip shaped like `yt-dlp_macos.zip`: the executable and `_internal/`
    /// at the top level.
    #[cfg(target_os = "macos")]
    fn folder_build_zip(version: &str) -> Vec<u8> {
        let build = tempfile::tempdir().unwrap();
        let contents = build.path().join("contents");
        fs::create_dir_all(contents.join("_internal")).unwrap();
        fs::write(contents.join("_internal/library"), "").unwrap();
        let executable = contents.join("yt-dlp_macos");
        fs::write(&executable, script(version)).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let zip = build.path().join("build.zip");
        let zipped = std::process::Command::new("/usr/bin/ditto")
            .args(["-c", "-k"])
            .arg(&contents)
            .arg(&zip)
            .status()
            .unwrap();
        assert!(zipped.success());
        fs::read(zip).unwrap()
    }

    #[cfg(target_os = "macos")]
    fn folder_source(key: &TestKey, version: &str) -> FakeSource {
        let zip = folder_build_zip(version);
        let hash = sha256_hex(&zip);
        FakeSource::serving(key, super::MACOS_FOLDER_ASSET, zip, &hash)
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_folder_build_replaces_the_single_file_build() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::create_dir_all(&engine_dir).unwrap();
        fs::write(engine_dir.join("yt-dlp"), script("2026.01.01")).unwrap();
        let source = folder_source(&key, TAG);
        assert_eq!(
            run(&source, &key, &engine_dir).unwrap(),
            UpdateOutcome::Updated(TAG.to_owned())
        );
        assert_eq!(engine_files(&engine_dir), ["yt-dlp_macos"]);
        let installed = installed_path(&engine_dir, true);
        assert_eq!(fs::read(&installed).unwrap(), script(TAG));
        assert!(engine_dir.join("yt-dlp_macos/_internal/library").is_file());
        // A second run finds the recorded zip hash and downloads nothing.
        assert_eq!(
            run(&source, &key, &engine_dir).unwrap(),
            UpdateOutcome::AlreadyLatest(TAG.to_owned())
        );
        assert_eq!(source.binary_downloads.get(), 1);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_newer_folder_build_replaces_the_old_folder() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        let old = folder_source(&key, TAG);
        run(&old, &key, &engine_dir).unwrap();
        fs::write(engine_dir.join("yt-dlp_macos/_internal/stale"), "").unwrap();
        let newer = FakeSource::serving(
            &key,
            super::MACOS_FOLDER_ASSET,
            folder_build_zip(TAG),
            &sha256_hex(b"different listing"),
        );
        // A hash mismatch keeps the installed folder untouched.
        let error = run(&newer, &key, &engine_dir).unwrap_err();
        assert!(matches!(error, UpdateError::HashMismatch(_)), "{error}");
        assert!(engine_dir.join("yt-dlp_macos/_internal/stale").is_file());
        fs::write(
            engine_dir
                .join("yt-dlp_macos")
                .join(super::FOLDER_SOURCE_HASH_FILE),
            "old",
        )
        .unwrap();
        run(&old, &key, &engine_dir).unwrap();
        assert!(!engine_dir.join("yt-dlp_macos/_internal/stale").exists());
        assert_eq!(engine_files(&engine_dir), ["yt-dlp_macos"]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_folder_build_reporting_another_version_is_not_installed() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::create_dir_all(&engine_dir).unwrap();
        fs::write(engine_dir.join("yt-dlp"), script("2026.01.01")).unwrap();
        let error = run(&folder_source(&key, "2025.01.01"), &key, &engine_dir).unwrap_err();
        assert!(matches!(error, UpdateError::WrongVersion { .. }), "{error}");
        assert_eq!(engine_files(&engine_dir), ["yt-dlp"]);
    }
}

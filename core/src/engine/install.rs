//! Installing a yt-dlp update into the data directory's `engine/` folder
//! (spec §11.3). The previous install stays in place until the new one has
//! passed every check, and is then swapped in by rename.
//!
//! The update is yt-dlp's folder build for this machine
//! ([`FolderBuild`]): a zip unpacked into `engine/yt-dlp-folder/`, with a
//! `.source-sha256` file inside recording which release asset it came from.

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::Path;

use super::check::{YT_DLP_PROBE_TIMEOUT, version_arguments};
use super::command::{isolated_command, run_probe};
use super::update::{
    FolderBuild, ReleaseSource, SIGNATURE_ASSET, SUMS_ASSET, UpdateError, sha256_hex, sum_for,
    verify_signature,
};
use super::version::parse_version;
use super::{EnginePart, YT_DLP_FOLDER};

/// Lock file inside `engine/` that keeps updates one at a time.
const LOCK_FILE: &str = ".update.lock";

/// File inside the folder build holding the SHA-256 of the zip it was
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
    /// yt-dlp's folder build for this machine, from `current_folder_build`.
    pub build: FolderBuild,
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
    let asset = request.build.asset;

    let release = source.latest()?;
    let sums = source.download(release.asset_url(SUMS_ASSET)?)?;
    let signature = source.download(release.asset_url(SIGNATURE_ASSET)?)?;
    verify_signature(request.public_key, &sums, &signature)?;
    let sums_text = std::str::from_utf8(&sums)
        .map_err(|_| UpdateError::Signature("the checksum list is not text".to_owned()))?;
    let expected = sum_for(sums_text, asset).ok_or(UpdateError::NotListed(asset))?;

    if installed_hash(request.engine_dir).is_some_and(|hash| hash.eq_ignore_ascii_case(expected)) {
        return Ok(UpdateOutcome::AlreadyLatest(release.tag));
    }

    let zip = source.download(release.asset_url(asset)?)?;
    if !sha256_hex(&zip).eq_ignore_ascii_case(expected) {
        return Err(UpdateError::HashMismatch(asset));
    }
    install_folder(request, &zip, expected, &release.tag, read_env)?;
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

/// SHA-256 of the zip the installed folder build came from; `None` when
/// there is none to read, which counts as "not the latest".
fn installed_hash(engine_dir: &Path) -> Option<String> {
    let recorded = engine_dir.join(YT_DLP_FOLDER).join(FOLDER_SOURCE_HASH_FILE);
    fs::read_to_string(recorded)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// Unpacks the folder build next to the target, checks it, then swaps it in.
/// The first run of a newly unpacked folder build is slow while virus
/// scanners check its libraries; checking it here pays that once, before it
/// is in use, and the scan result stays valid after the rename.
fn install_folder(
    request: &UpdateRequest<'_>,
    zip: &[u8],
    zip_hash: &str,
    tag: &str,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Result<(), UpdateError> {
    let staging = tempfile::Builder::new()
        .prefix(".yt-dlp-new-")
        .tempdir_in(request.engine_dir)?;
    let unpacked = staging.path().join(YT_DLP_FOLDER);
    unpack_zip(zip, request.build.asset, &unpacked)?;
    let executable = unpacked.join(request.build.executable);
    make_executable(&executable)?;
    fs::write(unpacked.join(FOLDER_SOURCE_HASH_FILE), zip_hash)?;
    check_reported_version(&executable, tag, read_env)?;
    swap_in_folder(request.engine_dir, &unpacked)?;
    remove_single_file_build(request.engine_dir);
    Ok(())
}

/// The archive's hash has already matched yt-dlp's signed checksum list, so
/// its entries come from yt-dlp's own release. `extract` still refuses any
/// entry whose path would land outside `destination`.
fn unpack_zip(zip: &[u8], asset: &str, destination: &Path) -> Result<(), UpdateError> {
    let unpack_error = |error: zip::result::ZipError| {
        UpdateError::NewBinaryFails(format!(
            "the downloaded {asset} cannot be unpacked: {error}"
        ))
    };
    zip::ZipArchive::new(io::Cursor::new(zip))
        .and_then(|mut archive| archive.extract(destination))
        .map_err(unpack_error)
}

/// Moves the current folder aside, moves the new one into place, and removes
/// the old one. Two renames, so a failure of the second puts the old folder
/// back.
fn swap_in_folder(engine_dir: &Path, unpacked: &Path) -> Result<(), UpdateError> {
    let target = engine_dir.join(YT_DLP_FOLDER);
    let aside = tempfile::Builder::new()
        .prefix(".yt-dlp-old-")
        .tempdir_in(engine_dir)?;
    let old = aside.path().join(YT_DLP_FOLDER);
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

/// Removes the single-file build (`engine/yt-dlp`, or `yt-dlp.exe` on
/// Windows) once the folder build is in place: lookup prefers the folder, so
/// the file never runs again.
fn remove_single_file_build(engine_dir: &Path) {
    // A failure is ignored: Windows cannot remove a file that is running, and
    // the unused file does no harm until a later update removes it.
    let _ = fs::remove_file(engine_dir.join(EnginePart::YtDlp.file_name()));
}

/// yt-dlp's macOS and Linux zips record the executable's mode; this also
/// covers a zip that does not.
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
    executable: &Path,
    tag: &str,
    read_env: impl Fn(&str) -> Option<OsString>,
) -> Result<(), UpdateError> {
    let mut command = isolated_command(executable, read_env);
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

/// The fake yt-dlp in these tests is a shell script, so they run on Unix.
#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::fs::{self, File};
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use zip::write::SimpleFileOptions;

    use super::{FOLDER_SOURCE_HASH_FILE, LOCK_FILE, UpdateOutcome, UpdateRequest, update_yt_dlp};
    use crate::engine::update::test_key::TestKey;
    use crate::engine::update::{
        FolderBuild, Release, ReleaseAsset, ReleaseSource, SIGNATURE_ASSET, SUMS_ASSET,
        UpdateError, sha256_hex,
    };
    use crate::engine::{YT_DLP_FOLDER, yt_dlp_folder_executable};

    const TAG: &str = "2026.12.06";
    const OLD_TAG: &str = "2026.01.01";
    const BUILD: FolderBuild = FolderBuild {
        asset: "yt-dlp_test.zip",
        executable: "yt-dlp_test",
    };

    fn script(version: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho {version}\n").into_bytes()
    }

    /// A zip shaped like yt-dlp's folder builds: the executable and
    /// `_internal/` at the top level, plus any `extra` entries.
    fn folder_zip(version: &str, extra: &[&str]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        writer.add_directory("_internal/", options).unwrap();
        writer.start_file("_internal/library", options).unwrap();
        for name in extra {
            writer.start_file(*name, options).unwrap();
        }
        writer
            .start_file(BUILD.executable, options.unix_permissions(0o755))
            .unwrap();
        writer.write_all(&script(version)).unwrap();
        writer.finish().unwrap().into_inner()
    }

    /// A release served from memory, signed with a test key.
    struct FakeSource {
        release: Release,
        files: HashMap<String, Vec<u8>>,
        zip_downloads: Cell<usize>,
    }

    impl FakeSource {
        fn new(key: &TestKey, zip: Vec<u8>, listed_hash: &str) -> Self {
            let sums = format!("{listed_hash}  {}\n", BUILD.asset).into_bytes();
            let signature = key.sign(&sums);
            let files: HashMap<String, Vec<u8>> = [
                (BUILD.asset, zip),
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
                zip_downloads: Cell::new(0),
            }
        }

        fn honest(key: &TestKey, zip: Vec<u8>) -> Self {
            let hash = sha256_hex(&zip);
            Self::new(key, zip, &hash)
        }
    }

    impl ReleaseSource for FakeSource {
        fn latest(&self) -> Result<Release, UpdateError> {
            Ok(self.release.clone())
        }

        fn download(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
            if url.ends_with(BUILD.asset) {
                self.zip_downloads.set(self.zip_downloads.get() + 1);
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
            build: BUILD,
            public_key: &public_key,
        };
        update_yt_dlp(source, &request, no_env)
    }

    fn installed(engine_dir: &Path) -> PathBuf {
        yt_dlp_folder_executable(engine_dir, BUILD)
    }

    /// Entries in the engine folder other than the lock file.
    fn engine_files(engine_dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(engine_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != LOCK_FILE)
            .collect();
        names.sort();
        names
    }

    /// An engine folder holding an installed folder build of `OLD_TAG`.
    fn engine_with_old_folder(root: &Path) -> PathBuf {
        let engine_dir = root.join("engine");
        let folder = engine_dir.join(YT_DLP_FOLDER);
        fs::create_dir_all(folder.join("_internal")).unwrap();
        fs::write(folder.join("_internal/stale"), "").unwrap();
        fs::write(folder.join(FOLDER_SOURCE_HASH_FILE), "old").unwrap();
        fs::write(installed(&engine_dir), script(OLD_TAG)).unwrap();
        engine_dir
    }

    #[test]
    fn a_verified_release_is_unpacked_and_executable() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        let zip = folder_zip(TAG, &[]);
        let hash = sha256_hex(&zip);
        let source = FakeSource::honest(&key, zip);
        assert_eq!(
            run(&source, &key, &engine_dir).unwrap(),
            UpdateOutcome::Updated(TAG.to_owned())
        );
        assert_eq!(engine_files(&engine_dir), [YT_DLP_FOLDER]);
        let executable = installed(&engine_dir);
        assert_eq!(fs::read(&executable).unwrap(), script(TAG));
        assert_eq!(
            fs::metadata(&executable).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let folder = engine_dir.join(YT_DLP_FOLDER);
        assert!(folder.join("_internal/library").is_file());
        assert_eq!(
            fs::read_to_string(folder.join(FOLDER_SOURCE_HASH_FILE)).unwrap(),
            hash
        );
    }

    /// The installed folder is set up by hand rather than by a first update:
    /// taking the update lock a second time in one test can find it still
    /// held by a process another test thread is starting, which inherits the
    /// open lock file until it runs its program.
    #[test]
    fn the_same_release_is_already_latest_without_downloading_it() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = engine_with_old_folder(data.path());
        let zip = folder_zip(TAG, &[]);
        fs::write(
            engine_dir.join(YT_DLP_FOLDER).join(FOLDER_SOURCE_HASH_FILE),
            sha256_hex(&zip),
        )
        .unwrap();
        let source = FakeSource::honest(&key, zip);
        assert_eq!(
            run(&source, &key, &engine_dir).unwrap(),
            UpdateOutcome::AlreadyLatest(TAG.to_owned())
        );
        assert_eq!(source.zip_downloads.get(), 0);
    }

    #[test]
    fn a_newer_release_replaces_the_old_folder() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = engine_with_old_folder(data.path());
        let source = FakeSource::honest(&key, folder_zip(TAG, &[]));
        run(&source, &key, &engine_dir).unwrap();
        assert_eq!(fs::read(installed(&engine_dir)).unwrap(), script(TAG));
        assert!(
            !engine_dir
                .join(YT_DLP_FOLDER)
                .join("_internal/stale")
                .exists()
        );
        assert_eq!(engine_files(&engine_dir), [YT_DLP_FOLDER]);
    }

    #[test]
    fn the_folder_build_replaces_the_single_file_build() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::create_dir_all(&engine_dir).unwrap();
        fs::write(engine_dir.join("yt-dlp"), script(OLD_TAG)).unwrap();
        let source = FakeSource::honest(&key, folder_zip(TAG, &[]));
        run(&source, &key, &engine_dir).unwrap();
        assert_eq!(engine_files(&engine_dir), [YT_DLP_FOLDER]);
    }

    /// Runs a failing update over an installed old folder and checks the old
    /// one is untouched and no staging folder is left behind.
    fn assert_old_folder_kept(source: &FakeSource, key: &TestKey) -> UpdateError {
        let data = tempfile::tempdir().unwrap();
        let engine_dir = engine_with_old_folder(data.path());
        let error = run(source, key, &engine_dir).unwrap_err();
        assert_eq!(fs::read(installed(&engine_dir)).unwrap(), script(OLD_TAG));
        assert!(
            engine_dir
                .join(YT_DLP_FOLDER)
                .join("_internal/stale")
                .is_file()
        );
        assert_eq!(engine_files(&engine_dir), [YT_DLP_FOLDER]);
        error
    }

    #[test]
    fn a_signature_from_another_key_fails() {
        let signer = TestKey::generate();
        let trusted = TestKey::generate();
        let source = FakeSource::honest(&signer, folder_zip(TAG, &[]));
        let error = assert_old_folder_kept(&source, &trusted);
        assert!(matches!(error, UpdateError::Signature(_)), "{error}");
    }

    #[test]
    fn a_zip_that_does_not_match_its_checksum_fails() {
        let key = TestKey::generate();
        let listed = sha256_hex(b"something else");
        let source = FakeSource::new(&key, folder_zip(TAG, &[]), &listed);
        let error = assert_old_folder_kept(&source, &key);
        assert!(
            matches!(error, UpdateError::HashMismatch(asset) if asset == BUILD.asset),
            "{error}"
        );
    }

    #[test]
    fn a_build_reporting_another_version_is_not_installed() {
        let key = TestKey::generate();
        let source = FakeSource::honest(&key, folder_zip("2025.01.01", &[]));
        let error = assert_old_folder_kept(&source, &key);
        assert_eq!(
            error.to_string(),
            "the new yt-dlp reports version 2025.01.01, expected 2026.12.06"
        );
    }

    #[test]
    fn a_zip_entry_outside_the_folder_is_refused() {
        let key = TestKey::generate();
        let source = FakeSource::honest(&key, folder_zip(TAG, &["../../escaped"]));
        let error = assert_old_folder_kept(&source, &key);
        assert!(matches!(error, UpdateError::NewBinaryFails(_)), "{error}");
    }

    #[test]
    fn a_second_update_at_the_same_time_is_refused() {
        let key = TestKey::generate();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::create_dir_all(&engine_dir).unwrap();
        let held = File::create(engine_dir.join(LOCK_FILE)).unwrap();
        held.lock().unwrap();
        let source = FakeSource::honest(&key, folder_zip(TAG, &[]));
        let error = run(&source, &key, &engine_dir).unwrap_err();
        assert!(matches!(error, UpdateError::Busy), "{error}");
    }
}

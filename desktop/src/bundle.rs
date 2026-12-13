//! First launch: the engine parts shipped inside the app are copied into
//! the data directory's `engine/` folder, where the CLI finds them too
//! (spec §10.1). Parts already there are kept: they may be newer, for
//! example after an engine update.
//!
//! A part is a file, or for yt-dlp's folder build, a folder. A folder
//! is copied under a temporary name and renamed into place, so a copy cut
//! short by a quit never looks like an installed part.
//!
//! The Linux packages ship the folder build as yt-dlp's own zip,
//! `yt-dlp-folder.zip`, unpacked here into `engine/yt-dlp-folder/`: the
//! AppImage tool checks every library it packs and fails on the folder
//! build's own Python libraries, which Ubuntu does not have.

use std::fs;
use std::io;
use std::path::Path;

use grabbr::engine::YT_DLP_FOLDER;
use grabbr::engine::install::FOLDER_SOURCE_HASH_FILE;
use grabbr::engine::update::{FolderBuild, current_folder_build, sha256_hex};

/// The zipped folder build inside the Linux packages.
const SHIPPED_FOLDER_ZIP: &str = "yt-dlp-folder.zip";

pub fn install_missing(shipped: &Path, engine_dir: &Path) -> io::Result<usize> {
    let Ok(entries) = fs::read_dir(shipped) else {
        // Development builds ship no engine; PATH is used instead.
        return Ok(0);
    };
    fs::create_dir_all(engine_dir)?;
    let mut copied = 0;
    for entry in entries {
        let entry = entry?;
        if entry.file_name() == SHIPPED_FOLDER_ZIP {
            let target = engine_dir.join(YT_DLP_FOLDER);
            if let (false, Some(build)) = (target.exists(), current_folder_build()) {
                install_zipped_folder(&entry.path(), build, engine_dir, &target)?;
                copied += 1;
            }
            continue;
        }
        let target = engine_dir.join(entry.file_name());
        if target.exists() {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_file() {
            // fs::copy keeps the permission bits, so executables stay executable.
            fs::copy(entry.path(), &target)?;
        } else if kind.is_dir() {
            install_folder(&entry.path(), engine_dir, &target)?;
        } else {
            continue;
        }
        copied += 1;
    }
    Ok(copied)
}

fn install_folder(source: &Path, engine_dir: &Path, target: &Path) -> io::Result<()> {
    let staging = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(engine_dir)?;
    let copy = staging.path().join("part");
    copy_folder(source, &copy)?;
    fs::rename(&copy, target)
}

/// Unpacks the shipped zip as `--update-engine` unpacks a downloaded one,
/// with the zip's hash recorded so a later update can tell it is already the
/// latest (spec §11.3). Done here rather than through grabbr so the published
/// grabbr 0.0.4 matches the library this app is built with.
fn install_zipped_folder(
    zip_path: &Path,
    build: FolderBuild,
    engine_dir: &Path,
    target: &Path,
) -> io::Result<()> {
    let zip = fs::read(zip_path)?;
    let staging = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(engine_dir)?;
    let unpacked = staging.path().join("part");
    // `extract` refuses entries whose path would land outside `unpacked`.
    zip::ZipArchive::new(io::Cursor::new(zip.as_slice()))
        .and_then(|mut archive| archive.extract(&unpacked))
        .map_err(io::Error::other)?;
    make_executable(&unpacked.join(build.executable))?;
    fs::write(unpacked.join(FOLDER_SOURCE_HASH_FILE), sha256_hex(&zip))?;
    fs::rename(&unpacked, target)
}

/// yt-dlp's Linux zips record the executable's mode; this covers one that
/// does not.
#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Copies files and folders; anything else (links, devices) is skipped, as
/// the shipped engine has none.
fn copy_folder(source: &Path, target: &Path) -> io::Result<()> {
    fs::create_dir(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let destination = target.join(entry.file_name());
        if kind.is_dir() {
            copy_folder(&entry.path(), &destination)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &destination)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_only_missing_parts() {
        let shipped = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::write(shipped.path().join("yt-dlp"), "new").unwrap();
        fs::write(shipped.path().join("ffmpeg"), "shipped").unwrap();
        fs::create_dir_all(&engine_dir).unwrap();
        fs::write(engine_dir.join("yt-dlp"), "updated").unwrap();
        assert_eq!(install_missing(shipped.path(), &engine_dir).unwrap(), 1);
        assert_eq!(
            fs::read_to_string(engine_dir.join("yt-dlp")).unwrap(),
            "updated"
        );
        assert_eq!(
            fs::read_to_string(engine_dir.join("ffmpeg")).unwrap(),
            "shipped"
        );
        assert_eq!(
            install_missing(&data.path().join("none"), &engine_dir).unwrap(),
            0
        );
    }

    #[test]
    fn copies_a_missing_folder_part_with_its_contents() {
        let shipped = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        let folder = shipped.path().join("yt-dlp-folder");
        fs::create_dir_all(folder.join("_internal/nested")).unwrap();
        fs::write(folder.join("yt-dlp_macos"), "program").unwrap();
        fs::write(folder.join("_internal/nested/library"), "library").unwrap();
        assert_eq!(install_missing(shipped.path(), &engine_dir).unwrap(), 1);
        let installed = engine_dir.join("yt-dlp-folder");
        assert_eq!(
            fs::read_to_string(installed.join("_internal/nested/library")).unwrap(),
            "library"
        );
        // Only the part itself is left in engine/: no staging folder.
        let names: Vec<_> = fs::read_dir(&engine_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["yt-dlp-folder"]);
        // An installed folder is kept, as files are.
        fs::write(installed.join("yt-dlp_macos"), "updated").unwrap();
        assert_eq!(install_missing(shipped.path(), &engine_dir).unwrap(), 0);
        assert_eq!(
            fs::read_to_string(installed.join("yt-dlp_macos")).unwrap(),
            "updated"
        );
    }

    #[test]
    fn unpacks_the_shipped_folder_zip_once() {
        use std::io::Write;
        let build = current_folder_build().unwrap();
        let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("_internal/library", options).unwrap();
        writer.start_file(build.executable, options).unwrap();
        writer.write_all(b"program").unwrap();
        let zip = writer.finish().unwrap().into_inner();

        let shipped = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let engine_dir = data.path().join("engine");
        fs::write(shipped.path().join(SHIPPED_FOLDER_ZIP), &zip).unwrap();
        assert_eq!(install_missing(shipped.path(), &engine_dir).unwrap(), 1);
        let installed = engine_dir.join(YT_DLP_FOLDER);
        assert_eq!(
            fs::read_to_string(installed.join(build.executable)).unwrap(),
            "program"
        );
        assert!(installed.join("_internal/library").is_file());
        assert_eq!(
            fs::read_to_string(installed.join(FOLDER_SOURCE_HASH_FILE)).unwrap(),
            sha256_hex(&zip)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(installed.join(build.executable))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111);
        }
        // The zip itself is not copied, and an installed folder is kept.
        let names: Vec<_> = fs::read_dir(&engine_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, [YT_DLP_FOLDER]);
        assert_eq!(install_missing(shipped.path(), &engine_dir).unwrap(), 0);
    }
}

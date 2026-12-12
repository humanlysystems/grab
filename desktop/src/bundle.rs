//! First launch: the engine parts shipped inside the app are copied into
//! the data directory's `engine/` folder, where the CLI finds them too
//! (spec §10.1). Parts already there are kept: they may be newer, for
//! example after an engine update.
//!
//! A part is a file, or on macOS yt-dlp's folder build, a folder. A folder
//! is copied under a temporary name and renamed into place, so a copy cut
//! short by a quit never looks like an installed part.

use std::fs;
use std::io;
use std::path::Path;

pub fn install_missing(shipped: &Path, engine_dir: &Path) -> io::Result<usize> {
    let Ok(entries) = fs::read_dir(shipped) else {
        // Development builds ship no engine; PATH is used instead.
        return Ok(0);
    };
    fs::create_dir_all(engine_dir)?;
    let mut copied = 0;
    for entry in entries {
        let entry = entry?;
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
        let folder = shipped.path().join("yt-dlp_macos");
        fs::create_dir_all(folder.join("_internal/nested")).unwrap();
        fs::write(folder.join("yt-dlp_macos"), "program").unwrap();
        fs::write(folder.join("_internal/nested/library"), "library").unwrap();
        assert_eq!(install_missing(shipped.path(), &engine_dir).unwrap(), 1);
        let installed = engine_dir.join("yt-dlp_macos");
        assert_eq!(
            fs::read_to_string(installed.join("_internal/nested/library")).unwrap(),
            "library"
        );
        // Only the part itself is left in engine/: no staging folder.
        let names: Vec<_> = fs::read_dir(&engine_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["yt-dlp_macos"]);
        // An installed folder is kept, as files are.
        fs::write(installed.join("yt-dlp_macos"), "updated").unwrap();
        assert_eq!(install_missing(shipped.path(), &engine_dir).unwrap(), 0);
        assert_eq!(
            fs::read_to_string(installed.join("yt-dlp_macos")).unwrap(),
            "updated"
        );
    }
}

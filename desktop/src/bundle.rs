//! First launch: the engine parts shipped inside the app are copied into
//! the data directory's `engine/` folder, where the CLI finds them too
//! (spec §10.1). Parts already there are kept: they may be newer, for
//! example after an engine update.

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
        if !entry.file_type()?.is_file() {
            continue;
        }
        let target = engine_dir.join(entry.file_name());
        if target.exists() {
            continue;
        }
        // fs::copy keeps the permission bits, so executables stay executable.
        fs::copy(entry.path(), &target)?;
        copied += 1;
    }
    Ok(copied)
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
}

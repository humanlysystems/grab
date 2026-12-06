//! Final paths (spec §5.2, §5.4, §5.5): platform folders, collision
//! suffixes, the OS path limit, and moving finished files into place.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::media::{FailureCode, ItemFailure};
use crate::template::RenderedName;

/// Longest path, in bytes, the OS accepts.
const PATH_LIMIT_BYTES: usize = if cfg!(target_os = "macos") {
    1024
} else if cfg!(windows) {
    32_767
} else {
    4096
};

/// Directory an item's rendered name is placed under.
pub fn item_base_dir(output_dir: &Path, platform_dirs: bool, platform: &str) -> PathBuf {
    if platform_dirs {
        output_dir.join(platform)
    } else {
        output_dir.to_path_buf()
    }
}

/// The rendered path with the smallest collision number that `is_taken`
/// accepts: no suffix, then `(2)`, `(3)`, …
pub fn first_free_path(
    base_dir: &Path,
    rendered: &RenderedName,
    is_taken: &mut dyn FnMut(&Path) -> bool,
) -> Result<PathBuf, ItemFailure> {
    let candidates = std::iter::once(None).chain((2..).map(Some));
    for collision in candidates {
        let path = base_dir.join(rendered.relative_path(collision));
        check_length(&path)?;
        if !is_taken(&path) {
            return Ok(path);
        }
    }
    unreachable!("the collision numbers never run out")
}

pub fn check_length(path: &Path) -> Result<(), ItemFailure> {
    if path.as_os_str().len() > PATH_LIMIT_BYTES {
        return Err(ItemFailure::new(
            FailureCode::PathTooLong,
            format!(
                "path is longer than {PATH_LIMIT_BYTES} bytes: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Something exists at `path`, including a dangling symbolic link.
pub fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Maps a write error to its failure code.
pub fn write_failure(error: &io::Error, what: &Path) -> ItemFailure {
    let code = if error.kind() == io::ErrorKind::StorageFull {
        FailureCode::DiskFull
    } else {
        FailureCode::WriteDenied
    };
    ItemFailure::new(code, format!("cannot write {}: {error}", what.display()))
}

/// Moves a finished file to its final path. A rename across file systems
/// becomes a copy into the destination folder followed by a rename there,
/// so the final path never holds a partial file.
pub fn install(finished: &Path, final_path: &Path) -> Result<(), ItemFailure> {
    let parent = final_path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|error| write_failure(&error, parent))?;
    match fs::rename(finished, final_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            let staged = tempfile::NamedTempFile::new_in(parent)
                .map_err(|error| write_failure(&error, parent))?;
            fs::copy(finished, staged.path()).map_err(|error| write_failure(&error, final_path))?;
            staged
                .persist(final_path)
                .map_err(|error| write_failure(&error.error, final_path))?;
            Ok(())
        }
        Err(error) => Err(write_failure(&error, final_path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Format;
    use crate::template::{Template, TemplateValues};

    fn rendered(template: &str) -> RenderedName {
        let values = TemplateValues {
            title: "Morning light",
            uploader: Some("Ana"),
            id: "x1",
            platform: "YouTube",
            upload_date: None,
            collection_title: None,
            collection_position: None,
            quality_label: "1080p",
            format: Format::Mp4,
        };
        Template::parse(template).unwrap().render(&values).unwrap()
    }

    #[test]
    fn platform_folder_is_optional() {
        let output = Path::new("/m/grab");
        assert_eq!(
            item_base_dir(output, true, "YouTube"),
            Path::new("/m/grab/YouTube")
        );
        assert_eq!(item_base_dir(output, false, "YouTube"), output);
    }

    #[test]
    fn collisions_take_the_smallest_free_number() {
        let name = rendered("{title}");
        let taken = [
            PathBuf::from("/m/Morning light.mp4"),
            PathBuf::from("/m/Morning light (2).mp4"),
        ];
        let path = first_free_path(Path::new("/m"), &name, &mut |path| {
            taken.iter().any(|t| t == path)
        })
        .unwrap();
        assert_eq!(path, Path::new("/m/Morning light (3).mp4"));
    }

    #[test]
    fn overlong_paths_fail() {
        let name = rendered("{title}");
        let deep: PathBuf = std::iter::repeat_n("d".repeat(200), 40).collect();
        let error = first_free_path(&deep, &name, &mut |_| false).unwrap_err();
        assert_eq!(error.code, FailureCode::PathTooLong);
    }

    #[test]
    fn install_creates_folders_and_moves_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let finished = directory.path().join("output.mp4");
        fs::write(&finished, b"media").unwrap();
        let final_path = directory.path().join("YouTube/Sets/01 – a.mp4");
        install(&finished, &final_path).unwrap();
        assert_eq!(fs::read(&final_path).unwrap(), b"media");
        assert!(!finished.exists());
    }
}

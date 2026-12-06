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

/// What is at a candidate path, as far as planning is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occupant {
    Nothing,
    /// Reserved by an earlier item of this run or by another run.
    Reserved,
    RegularFile,
    Directory,
    SymbolicLink,
}

/// Looks at `path` without following a symbolic link there.
pub fn occupant_on_disk(path: &Path) -> Occupant {
    match fs::symlink_metadata(path) {
        Err(_) => Occupant::Nothing,
        Ok(metadata) if metadata.file_type().is_symlink() => Occupant::SymbolicLink,
        Ok(metadata) if metadata.is_dir() => Occupant::Directory,
        Ok(_) => Occupant::RegularFile,
    }
}

/// Spec §5.5 steps 3–5: the smallest free collision number, or an existing
/// regular file to replace with `--overwrite`. A symbolic link at the path,
/// or a directory there with `--overwrite`, fails the item.
pub fn choose_path(
    base_dir: &Path,
    rendered: &RenderedName,
    overwrite: bool,
    occupant: &mut dyn FnMut(&Path) -> Occupant,
) -> Result<PathBuf, ItemFailure> {
    let candidates = std::iter::once(None).chain((2..).map(Some));
    for collision in candidates {
        let path = base_dir.join(rendered.relative_path(collision));
        check_length(&path)?;
        match occupant(&path) {
            Occupant::Nothing => return Ok(path),
            Occupant::RegularFile if overwrite => return Ok(path),
            Occupant::SymbolicLink => return Err(denied(&path, "a symbolic link is in the way")),
            Occupant::Directory if overwrite => {
                return Err(denied(&path, "a directory is in the way"));
            }
            Occupant::Reserved | Occupant::RegularFile | Occupant::Directory => {}
        }
    }
    unreachable!("the collision numbers never run out")
}

fn denied(path: &Path, reason: &str) -> ItemFailure {
    ItemFailure::new(
        FailureCode::WriteDenied,
        format!("cannot write {}: {reason}", path.display()),
    )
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

/// Maps a write error to its failure code.
pub fn write_failure(error: &io::Error, what: &Path) -> ItemFailure {
    let code = if error.kind() == io::ErrorKind::StorageFull {
        FailureCode::DiskFull
    } else {
        FailureCode::WriteDenied
    };
    ItemFailure::new(code, format!("cannot write {}: {error}", what.display()))
}

/// Creates the folders between `root` and `directory` one at a time,
/// refusing to go through a symbolic link (spec §5.5 step 5). `root` is the
/// user's download folder and may itself be a link.
pub fn create_folders(root: &Path, directory: &Path) -> Result<(), ItemFailure> {
    fs::create_dir_all(root).map_err(|error| write_failure(&error, root))?;
    let relative = directory.strip_prefix(root).unwrap_or(Path::new(""));
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        match occupant_on_disk(&current) {
            Occupant::Directory => {}
            Occupant::Nothing => match fs::create_dir(&current) {
                Ok(()) => {}
                // Another run made it a moment ago; check what it is.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if occupant_on_disk(&current) != Occupant::Directory {
                        return Err(denied(&current, "not a directory"));
                    }
                }
                Err(error) => return Err(write_failure(&error, &current)),
            },
            Occupant::SymbolicLink => {
                return Err(denied(&current, "a symbolic link is in the way"));
            }
            Occupant::RegularFile | Occupant::Reserved => {
                return Err(denied(&current, "a file is in the way"));
            }
        }
    }
    Ok(())
}

/// Moves a finished file to its final path (spec §5.5). With `overwrite`
/// an existing regular file is replaced in one rename; without it nothing
/// that appeared since planning is ever replaced. Across file systems the
/// file is copied into the destination folder first, so the final path
/// never holds a partial file.
pub fn install(
    finished: &Path,
    root: &Path,
    final_path: &Path,
    overwrite: bool,
) -> Result<(), ItemFailure> {
    let parent = final_path.parent().unwrap_or(root);
    create_folders(root, parent)?;
    match occupant_on_disk(final_path) {
        Occupant::Nothing => {}
        Occupant::RegularFile if overwrite => {}
        Occupant::SymbolicLink => return Err(denied(final_path, "a symbolic link is in the way")),
        Occupant::Directory => return Err(denied(final_path, "a directory is in the way")),
        Occupant::RegularFile | Occupant::Reserved => {
            return Err(denied(final_path, "a file appeared there during the run"));
        }
    }
    let staged_copy;
    let source = if same_file_system(finished, parent) {
        finished
    } else {
        staged_copy = tempfile::NamedTempFile::new_in(parent)
            .map_err(|error| write_failure(&error, parent))?;
        fs::copy(finished, staged_copy.path())
            .map_err(|error| write_failure(&error, final_path))?;
        staged_copy.path()
    };
    if overwrite {
        fs::rename(source, final_path).map_err(|error| write_failure(&error, final_path))
    } else {
        move_without_replacing(source, final_path)
    }
}

/// A hard link fails when the target exists, which a plain rename would
/// silently replace. File systems without hard links fall back to a rename
/// right after the check in [`install`].
fn move_without_replacing(source: &Path, target: &Path) -> Result<(), ItemFailure> {
    match fs::hard_link(source, target) {
        Ok(()) => {
            // The source is a work file; a leftover is removed with its work folder.
            let _ = fs::remove_file(source);
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Err(denied(target, "a file appeared there during the run"))
        }
        Err(_) => fs::rename(source, target).map_err(|error| write_failure(&error, target)),
    }
}

/// Whether a rename from `file` into `directory` stays on one file system.
#[cfg(unix)]
fn same_file_system(file: &Path, directory: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(file), fs::metadata(directory)) {
        (Ok(file), Ok(directory)) => file.dev() == directory.dev(),
        _ => false,
    }
}

/// Without device numbers, a copy is always made; it is only slower.
#[cfg(not(unix))]
fn same_file_system(_file: &Path, _directory: &Path) -> bool {
    false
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

    fn on(taken: &[PathBuf], kind: Occupant) -> impl FnMut(&Path) -> Occupant + '_ {
        move |path| {
            if taken.iter().any(|t| t == path) {
                kind
            } else {
                Occupant::Nothing
            }
        }
    }

    #[test]
    fn overwrite_replaces_files_but_never_directories_or_links() {
        let name = rendered("{title}");
        let base = Path::new("/m");
        let taken = [PathBuf::from("/m/Morning light.mp4")];
        let file = choose_path(base, &name, true, &mut on(&taken, Occupant::RegularFile)).unwrap();
        assert_eq!(file, Path::new("/m/Morning light.mp4"));
        let kept = choose_path(base, &name, false, &mut on(&taken, Occupant::RegularFile)).unwrap();
        assert_eq!(kept, Path::new("/m/Morning light (2).mp4"));
        let reserved = choose_path(base, &name, true, &mut on(&taken, Occupant::Reserved)).unwrap();
        assert_eq!(reserved, Path::new("/m/Morning light (2).mp4"));
        let folder = choose_path(base, &name, true, &mut on(&taken, Occupant::Directory));
        assert_eq!(folder.unwrap_err().code, FailureCode::WriteDenied);
        let moved = choose_path(base, &name, false, &mut on(&taken, Occupant::Directory)).unwrap();
        assert_eq!(moved, Path::new("/m/Morning light (2).mp4"));
        let link = choose_path(base, &name, false, &mut on(&taken, Occupant::SymbolicLink));
        assert_eq!(link.unwrap_err().code, FailureCode::WriteDenied);
    }

    #[test]
    fn collisions_take_the_smallest_free_number() {
        let name = rendered("{title}");
        let taken = [
            PathBuf::from("/m/Morning light.mp4"),
            PathBuf::from("/m/Morning light (2).mp4"),
        ];
        let path = choose_path(
            Path::new("/m"),
            &name,
            false,
            &mut on(&taken, Occupant::RegularFile),
        )
        .unwrap();
        assert_eq!(path, Path::new("/m/Morning light (3).mp4"));
    }

    #[test]
    fn overlong_paths_fail() {
        let name = rendered("{title}");
        let deep: PathBuf = std::iter::repeat_n("d".repeat(200), 40).collect();
        let error = choose_path(&deep, &name, false, &mut |_| Occupant::Nothing).unwrap_err();
        assert_eq!(error.code, FailureCode::PathTooLong);
    }

    #[test]
    fn install_creates_folders_and_moves_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let finished = directory.path().join("output.mp4");
        fs::write(&finished, b"media").unwrap();
        let final_path = directory.path().join("YouTube/Sets/01 – a.mp4");
        install(&finished, directory.path(), &final_path, false).unwrap();
        assert_eq!(fs::read(&final_path).unwrap(), b"media");
        assert!(!finished.exists());
    }

    #[test]
    fn install_never_replaces_without_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let finished = directory.path().join("output.mp4");
        let final_path = directory.path().join("a.mp4");
        fs::write(&final_path, b"old").unwrap();
        fs::write(&finished, b"new").unwrap();
        let error = install(&finished, directory.path(), &final_path, false).unwrap_err();
        assert_eq!(error.code, FailureCode::WriteDenied);
        assert_eq!(fs::read(&final_path).unwrap(), b"old");
        install(&finished, directory.path(), &final_path, true).unwrap();
        assert_eq!(fs::read(&final_path).unwrap(), b"new");
    }

    #[test]
    #[cfg(unix)]
    fn install_refuses_symbolic_links_in_created_folders() {
        let directory = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), directory.path().join("YouTube")).unwrap();
        let finished = directory.path().join("output.mp4");
        fs::write(&finished, b"new").unwrap();
        let final_path = directory.path().join("YouTube/a.mp4");
        let error = install(&finished, directory.path(), &final_path, false).unwrap_err();
        assert_eq!(error.code, FailureCode::WriteDenied);
        assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
    }
}

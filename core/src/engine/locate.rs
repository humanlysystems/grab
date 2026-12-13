//! Finding engine parts: the data directory's `engine/` folder first, then
//! `PATH` (spec §11.2). Inside `engine/` a part may have more than one
//! layout; see [`EnginePart::bundled_paths`].

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::EnginePart;

const ENGINE_DIR_NAME: &str = "engine";

pub fn engine_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(ENGINE_DIR_NAME)
}

/// Path of `part`, or `None` when it is neither bundled nor on `path_var`.
pub fn locate(
    part: EnginePart,
    engine_dir: Option<&Path>,
    path_var: Option<&OsStr>,
) -> Option<PathBuf> {
    let bundled = engine_dir.and_then(|directory| {
        part.bundled_paths(directory)
            .find(|candidate| is_executable_file(candidate))
    });
    if bundled.is_some() {
        return bundled;
    }
    std::env::split_paths(path_var?)
        .filter(|directory| !directory.as_os_str().is_empty())
        .map(|directory| directory.join(part.file_name()))
        .find(|candidate| is_executable_file(candidate))
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::Path;

    use super::{engine_dir, locate};
    use crate::engine::EnginePart;

    fn executable(path: &Path) {
        fs::write(path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn path_var(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    #[test]
    fn engine_dir_is_inside_the_data_dir() {
        assert_eq!(
            engine_dir(Path::new("/data/grab")),
            Path::new("/data/grab/engine")
        );
    }

    #[test]
    fn bundled_part_wins_over_path() {
        let root = tempfile::tempdir().unwrap();
        let (bundle, on_path) = (root.path().join("engine"), root.path().join("bin"));
        fs::create_dir_all(&bundle).unwrap();
        fs::create_dir_all(&on_path).unwrap();
        let name = EnginePart::Ffmpeg.file_name();
        executable(&bundle.join(name));
        executable(&on_path.join(name));
        let found = locate(
            EnginePart::Ffmpeg,
            Some(&bundle),
            Some(&path_var(&[&on_path])),
        );
        assert_eq!(found, Some(bundle.join(name)));
    }

    #[test]
    fn yt_dlp_folder_build_wins_over_the_single_file() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("engine");
        fs::create_dir_all(bundle.join(crate::engine::YT_DLP_FOLDER)).unwrap();
        let single_file = bundle.join(EnginePart::YtDlp.file_name());
        executable(&single_file);
        assert_eq!(
            locate(EnginePart::YtDlp, Some(&bundle), None),
            Some(single_file)
        );
        let build = crate::engine::update::current_folder_build().unwrap();
        let folder_executable = crate::engine::yt_dlp_folder_executable(&bundle, build);
        executable(&folder_executable);
        assert_eq!(
            locate(EnginePart::YtDlp, Some(&bundle), None),
            Some(folder_executable)
        );
    }

    #[test]
    fn path_entries_are_searched_in_order() {
        let root = tempfile::tempdir().unwrap();
        let (first, second) = (root.path().join("a"), root.path().join("b"));
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let name = EnginePart::Deno.file_name();
        executable(&first.join(name));
        executable(&second.join(name));
        let found = locate(
            EnginePart::Deno,
            Some(&root.path().join("engine")),
            Some(&path_var(&[&first, &second])),
        );
        assert_eq!(found, Some(first.join(name)));
    }

    #[test]
    fn without_a_data_dir_only_path_is_searched() {
        let root = tempfile::tempdir().unwrap();
        let name = EnginePart::Ffmpeg.file_name();
        executable(&root.path().join(name));
        let found = locate(EnginePart::Ffmpeg, None, Some(&path_var(&[root.path()])));
        assert_eq!(found, Some(root.path().join(name)));
    }

    #[test]
    #[cfg(unix)]
    fn files_without_execute_permission_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("ffprobe"), "").unwrap();
        let found = locate(
            EnginePart::Ffprobe,
            Some(&root.path().join("engine")),
            Some(&path_var(&[root.path()])),
        );
        assert_eq!(found, None);
    }

    #[test]
    fn missing_everywhere_is_none() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            locate(EnginePart::YtDlp, Some(&root.path().join("engine")), None),
            None
        );
        let empty = OsString::new();
        assert_eq!(
            locate(
                EnginePart::YtDlp,
                Some(&root.path().join("engine")),
                Some(&empty)
            ),
            None
        );
    }
}

//! The engine bundle: the external programs grab downloads and converts
//! media with (spec §1.2).

pub mod caps;
pub mod check;
pub mod command;
pub mod doctor;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod fake;
pub mod github;
pub mod install;
pub mod locate;
pub mod update;
pub mod version;

use std::path::{Path, PathBuf};

/// Folder inside `engine/` holding yt-dlp's folder build for this machine
/// ([`update::FolderBuild`]): the official zip unpacked, the executable next
/// to `_internal/`. One name on every system, so the release builds and the
/// installers need no per-platform paths.
pub const YT_DLP_FOLDER: &str = "yt-dlp-folder";

/// One program of the engine bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnginePart {
    YtDlp,
    Ffmpeg,
    Ffprobe,
    Deno,
}

impl EnginePart {
    /// Every part, in the order `--version` lists them.
    pub const ALL: [Self; 4] = [Self::YtDlp, Self::Ffmpeg, Self::Ffprobe, Self::Deno];

    /// Position in [`Self::ALL`].
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Name used in messages and in the `--version` line.
    pub const fn name(self) -> &'static str {
        match self {
            Self::YtDlp => "yt-dlp",
            Self::Ffmpeg => "ffmpeg",
            Self::Ffprobe => "ffprobe",
            Self::Deno => "deno",
        }
    }

    /// Paths inside `engine_dir` where this part may be installed, tried in
    /// order (spec §11.2). yt-dlp's folder build comes first; the single file
    /// stays accepted for engine folders set up before grab used the folder
    /// build.
    pub fn bundled_paths(self, engine_dir: &Path) -> impl Iterator<Item = PathBuf> {
        let folder_build = (self == Self::YtDlp)
            .then(update::current_folder_build)
            .flatten()
            .map(|build| yt_dlp_folder_executable(engine_dir, build));
        folder_build
            .into_iter()
            .chain(std::iter::once(engine_dir.join(self.file_name())))
    }

    /// Executable file name on this OS.
    pub const fn file_name(self) -> &'static str {
        match (self, cfg!(windows)) {
            (Self::YtDlp, true) => "yt-dlp.exe",
            (Self::Ffmpeg, true) => "ffmpeg.exe",
            (Self::Ffprobe, true) => "ffprobe.exe",
            (Self::Deno, true) => "deno.exe",
            (part, false) => part.name(),
        }
    }
}

/// Path of the folder build's executable inside `engine_dir`.
pub fn yt_dlp_folder_executable(engine_dir: &Path, build: update::FolderBuild) -> PathBuf {
    engine_dir.join(YT_DLP_FOLDER).join(build.executable)
}

#[cfg(test)]
mod tests {
    use super::EnginePart;

    #[test]
    fn parts_are_listed_in_version_line_order() {
        let names: Vec<&str> = EnginePart::ALL.iter().map(|part| part.name()).collect();
        assert_eq!(names, ["yt-dlp", "ffmpeg", "ffprobe", "deno"]);
    }

    #[test]
    fn index_is_the_position_in_all() {
        assert!(
            EnginePart::ALL
                .iter()
                .enumerate()
                .all(|(position, part)| part.index() == position)
        );
    }

    #[test]
    #[cfg(unix)]
    fn file_name_is_the_plain_name_on_unix() {
        assert!(
            EnginePart::ALL
                .iter()
                .all(|part| part.file_name() == part.name())
        );
    }

    #[test]
    #[cfg(windows)]
    fn file_name_has_exe_on_windows() {
        assert_eq!(EnginePart::YtDlp.file_name(), "yt-dlp.exe");
    }
}

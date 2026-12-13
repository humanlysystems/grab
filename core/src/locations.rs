//! Config file, data directory and default download directories
//! (spec §5.1 and §10.1).

use std::ffi::OsString;
use std::path::PathBuf;

use thiserror::Error;

const APP_DIRECTORY: &str = "grab";
const CONFIG_FILE_NAME: &str = "config.toml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locations {
    pub home: PathBuf,
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub default_video_dir: PathBuf,
    pub default_audio_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("cannot determine the home directory")]
pub struct NoHomeDirectory;

/// Locations for the current OS and user.
pub fn detect() -> Result<Locations, NoHomeDirectory> {
    let home = dirs::home_dir().ok_or(NoHomeDirectory)?;
    Ok(platform_locations(home))
}

#[cfg(target_os = "macos")]
fn platform_locations(home: PathBuf) -> Locations {
    let support = home
        .join("Library")
        .join("Application Support")
        .join(APP_DIRECTORY);
    Locations {
        config_file: support.join(CONFIG_FILE_NAME),
        data_dir: support,
        default_video_dir: home.join("Movies").join(APP_DIRECTORY),
        default_audio_dir: home.join("Music").join(APP_DIRECTORY),
        home,
    }
}

#[cfg(target_os = "windows")]
fn platform_locations(home: PathBuf) -> Locations {
    // `dirs` resolves these through the Windows Known Folder API.
    let roaming = dirs::config_dir().unwrap_or_else(|| home.join("AppData").join("Roaming"));
    let local = dirs::data_local_dir().unwrap_or_else(|| home.join("AppData").join("Local"));
    let videos = dirs::video_dir().unwrap_or_else(|| home.join("Videos"));
    let music = dirs::audio_dir().unwrap_or_else(|| home.join("Music"));
    Locations {
        config_file: roaming.join(APP_DIRECTORY).join(CONFIG_FILE_NAME),
        data_dir: local.join(APP_DIRECTORY),
        default_video_dir: videos.join(APP_DIRECTORY),
        default_audio_dir: music.join(APP_DIRECTORY),
        home,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_locations(home: PathBuf) -> Locations {
    xdg_locations(home, |name| std::env::var_os(name))
}

/// Linux/XDG rules, with the environment injected so they can be tested on
/// any OS. An empty or relative XDG value is ignored (spec §5.1, §10.1).
pub fn xdg_locations(home: PathBuf, read_env: impl Fn(&str) -> Option<OsString>) -> Locations {
    let base_directory = |variable: &str, fallback: &str| -> PathBuf {
        read_env(variable)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(fallback))
    };
    let config_home = base_directory("XDG_CONFIG_HOME", ".config");
    let data_home = base_directory("XDG_DATA_HOME", ".local/share");
    let videos = base_directory("XDG_VIDEOS_DIR", "Videos");
    let music = base_directory("XDG_MUSIC_DIR", "Music");
    Locations {
        config_file: config_home.join(APP_DIRECTORY).join(CONFIG_FILE_NAME),
        data_dir: data_home.join(APP_DIRECTORY),
        default_video_dir: videos.join(APP_DIRECTORY),
        default_audio_dir: music.join(APP_DIRECTORY),
        home,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn xdg_fallbacks_when_unset() {
        let locations = xdg_locations(PathBuf::from("/home/ana"), |_| None);
        assert_eq!(
            locations.config_file,
            Path::new("/home/ana/.config/grab/config.toml")
        );
        assert_eq!(locations.data_dir, Path::new("/home/ana/.local/share/grab"));
        assert_eq!(
            locations.default_video_dir,
            Path::new("/home/ana/Videos/grab")
        );
        assert_eq!(
            locations.default_audio_dir,
            Path::new("/home/ana/Music/grab")
        );
    }

    /// Unix only: "/cfg" is not an absolute path on Windows, and the XDG
    /// variables are read only on Linux and the BSDs.
    #[test]
    #[cfg(unix)]
    fn xdg_values_used_when_absolute_ignored_when_empty_or_relative() {
        let locations = xdg_locations(PathBuf::from("/home/ana"), |name| match name {
            "XDG_CONFIG_HOME" => Some("/cfg".into()),
            "XDG_DATA_HOME" => Some("".into()),
            "XDG_VIDEOS_DIR" => Some("relative/videos".into()),
            "XDG_MUSIC_DIR" => Some("/media/music".into()),
            _ => None,
        });
        assert_eq!(locations.config_file, Path::new("/cfg/grab/config.toml"));
        assert_eq!(locations.data_dir, Path::new("/home/ana/.local/share/grab"));
        assert_eq!(
            locations.default_video_dir,
            Path::new("/home/ana/Videos/grab")
        );
        assert_eq!(locations.default_audio_dir, Path::new("/media/music/grab"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_layout() {
        let locations = platform_locations(PathBuf::from("/Users/ana"));
        assert_eq!(
            locations.config_file,
            Path::new("/Users/ana/Library/Application Support/grab/config.toml")
        );
        assert_eq!(
            locations.default_video_dir,
            Path::new("/Users/ana/Movies/grab")
        );
        assert_eq!(
            locations.default_audio_dir,
            Path::new("/Users/ana/Music/grab")
        );
    }
}

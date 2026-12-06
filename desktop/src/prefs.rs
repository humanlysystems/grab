//! Desktop-only preferences, kept in `desktop.json` in the data directory.
//! They stay out of `config.toml` because the CLI warns about every unknown
//! config key (spec §10.3).

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use serde::{Deserialize, Serialize};

const PREFS_FILE: &str = "desktop.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Offer the copied link when the window gains focus.
    pub watch_clipboard: bool,
    /// Grab at once with the defaults instead of showing the preview.
    pub one_click: bool,
    /// Tray icon with the mini window.
    pub menu_bar: bool,
    /// Light, dark, or whatever the system uses.
    pub theme: ThemeChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    /// The app-wide window theme; `None` follows the system. The web views
    /// follow it too, so the stylesheet's `prefers-color-scheme` rules and
    /// the logo `<picture>` sources switch without a second code path.
    pub const fn window_theme(self) -> Option<tauri::Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(tauri::Theme::Light),
            Self::Dark => Some(tauri::Theme::Dark),
        }
    }
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            watch_clipboard: true,
            one_click: false,
            menu_bar: true,
            theme: ThemeChoice::System,
        }
    }
}

impl Prefs {
    /// A missing or damaged file means the defaults: these are conveniences,
    /// and the next save rewrites the file.
    pub fn load(data_dir: &Path) -> Self {
        fs::read(data_dir.join(PREFS_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        fs::create_dir_all(data_dir)?;
        let json = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        let mut staged = tempfile::NamedTempFile::new_in(data_dir)?;
        staged.write_all(&json)?;
        staged
            .persist(data_dir.join(PREFS_FILE))
            .map_err(|error| error.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_prefs_load_back_and_damage_means_defaults() {
        let data_dir = tempfile::tempdir().unwrap();
        assert_eq!(Prefs::load(data_dir.path()), Prefs::default());
        let changed = Prefs {
            one_click: true,
            ..Prefs::default()
        };
        changed.save(data_dir.path()).unwrap();
        assert_eq!(Prefs::load(data_dir.path()), changed);
        fs::write(data_dir.path().join(PREFS_FILE), "{").unwrap();
        assert_eq!(Prefs::load(data_dir.path()), Prefs::default());
    }

    #[test]
    fn theme_is_saved_by_name_and_older_files_follow_the_system() {
        let dark = Prefs {
            theme: ThemeChoice::Dark,
            ..Prefs::default()
        };
        let json = serde_json::to_string(&dark).unwrap();
        assert!(json.contains(r#""theme":"dark""#), "{json}");
        let older: Prefs = serde_json::from_str(r#"{"one_click":true}"#).unwrap();
        assert_eq!(older.theme, ThemeChoice::System);
        assert_eq!(ThemeChoice::System.window_theme(), None);
        assert_eq!(ThemeChoice::Light.window_theme(), Some(tauri::Theme::Light));
    }
}

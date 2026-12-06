//! The library index (spec §7.3): finished items by platform, video ID,
//! format and output recipe, shared with the desktop app as
//! `library.json` in the data directory.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::datalock::DataLock;
use crate::recipe::OutputRecipe;

const LIBRARY_FILE: &str = "library.json";
const FORMAT_VERSION: u32 = 1;

/// Requested trim bounds in milliseconds, as part of the recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrimRecord {
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryEntry {
    pub platform: String,
    pub id: String,
    pub format: String,
    pub quality: String,
    #[serde(default)]
    pub trim: Option<TrimRecord>,
    #[serde(default)]
    pub subs: Vec<String>,
    #[serde(default)]
    pub normalize: bool,
    /// Where the file was installed; it may have been moved or deleted since.
    pub path: PathBuf,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub uploader: Option<String>,
    #[serde(default)]
    pub bytes: u64,
    /// RFC 3339 time the entry was recorded.
    #[serde(default)]
    pub added: String,
    /// Length of the saved file in whole seconds (after trimming), for
    /// display; `None` when the site does not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u64>,
    /// Frame size of the saved video, for display; `None` for audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

impl LibraryEntry {
    /// Same item, format and recipe.
    pub fn matches(&self, platform: &str, id: &str, recipe: &OutputRecipe) -> bool {
        self.platform == platform
            && self.id == id
            && self.format == recipe.format.extension()
            && self.quality == recipe.quality
            && self.trim.map(|trim| (trim.start_ms, trim.end_ms)) == recipe.trim_ms
            && self.subs == recipe.subs
            && self.normalize == recipe.normalize
    }

    fn same_key(&self, other: &Self) -> bool {
        self.platform == other.platform
            && self.id == other.id
            && self.format == other.format
            && self.quality == other.quality
            && self.trim == other.trim
            && self.subs == other.subs
            && self.normalize == other.normalize
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct LibraryFile {
    version: u32,
    #[serde(default)]
    entries: Vec<LibraryEntry>,
}

#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("cannot read the library index {}: {source}", .path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("the library index {} is damaged: {reason}", .path.display())]
    Damaged { path: PathBuf, reason: String },
    #[error("cannot write the library index {}: {source}", .path.display())]
    Write { path: PathBuf, source: io::Error },
}

#[derive(Debug, Default, Clone)]
pub struct Library {
    entries: Vec<LibraryEntry>,
}

impl Library {
    /// Reads the index; a missing file is an empty library.
    pub fn load(data_dir: &Path) -> Result<Self, LibraryError> {
        let path = data_dir.join(LIBRARY_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => return Err(LibraryError::Read { path, source }),
        };
        let file: LibraryFile =
            serde_json::from_str(&text).map_err(|error| LibraryError::Damaged {
                path: path.clone(),
                reason: error.to_string(),
            })?;
        Ok(Self {
            entries: file.entries,
        })
    }

    pub fn entries(&self) -> &[LibraryEntry] {
        &self.entries
    }

    pub fn contains(&self, platform: &str, id: &str, recipe: &OutputRecipe) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.matches(platform, id, recipe))
    }

    fn save(&self, data_dir: &Path) -> Result<(), LibraryError> {
        let path = data_dir.join(LIBRARY_FILE);
        let write_error = |source: io::Error| LibraryError::Write {
            path: path.clone(),
            source,
        };
        let file = LibraryFile {
            version: FORMAT_VERSION,
            entries: self.entries.clone(),
        };
        let json = serde_json::to_vec_pretty(&file).map_err(|error| write_error(error.into()))?;
        let mut staged = tempfile::NamedTempFile::new_in(data_dir).map_err(write_error)?;
        staged.write_all(&json).map_err(write_error)?;
        staged.as_file().sync_all().map_err(write_error)?;
        staged
            .persist(&path)
            .map_err(|error| write_error(error.error))?;
        Ok(())
    }
}

/// Adds or replaces the entry with the same key. The index is re-read under
/// the data-directory lock, so entries another run added are kept.
pub fn record(data_dir: &Path, entry: LibraryEntry) -> Result<(), LibraryError> {
    update(data_dir, |library| {
        library
            .entries
            .retain(|existing| !existing.same_key(&entry));
        library.entries.push(entry);
        true
    })
    .map(drop)
}

/// Removes every entry for this item, format and recipe (desktop Library).
pub fn remove(data_dir: &Path, entry: &LibraryEntry) -> Result<bool, LibraryError> {
    update(data_dir, |library| {
        let before = library.entries.len();
        library.entries.retain(|existing| !existing.same_key(entry));
        library.entries.len() != before
    })
}

fn update(
    data_dir: &Path,
    change: impl FnOnce(&mut Library) -> bool,
) -> Result<bool, LibraryError> {
    let lock_error = |source: io::Error| LibraryError::Write {
        path: data_dir.join(LIBRARY_FILE),
        source,
    };
    let _lock = DataLock::acquire(data_dir).map_err(lock_error)?;
    let mut library = Library::load(data_dir)?;
    let changed = change(&mut library);
    if changed {
        library.save(data_dir)?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FileConfig;
    use crate::settings::{CliOverrides, Settings};

    fn recipe(cli: CliOverrides) -> OutputRecipe {
        let locations = crate::locations::xdg_locations("/home/ana".into(), |_| None);
        OutputRecipe::new(
            &Settings::resolve(cli, FileConfig::default(), &locations).unwrap(),
            None,
        )
    }

    fn entry(id: &str, recipe: &OutputRecipe) -> LibraryEntry {
        LibraryEntry {
            platform: "YouTube".to_owned(),
            id: id.to_owned(),
            format: recipe.format.extension().to_owned(),
            quality: recipe.quality.clone(),
            trim: recipe
                .trim_ms
                .map(|(start_ms, end_ms)| TrimRecord { start_ms, end_ms }),
            subs: recipe.subs.clone(),
            normalize: recipe.normalize,
            path: PathBuf::from(format!("/m/{id}.mp4")),
            title: id.to_owned(),
            uploader: None,
            bytes: 1,
            added: String::new(),
            duration_s: None,
            width: None,
            height: None,
        }
    }

    #[test]
    fn missing_index_is_empty_and_records_are_found() {
        let data_dir = tempfile::tempdir().unwrap();
        let plain = recipe(CliOverrides::default());
        assert!(Library::load(data_dir.path()).unwrap().entries().is_empty());
        record(data_dir.path(), entry("a", &plain)).unwrap();
        let library = Library::load(data_dir.path()).unwrap();
        assert!(library.contains("YouTube", "a", &plain));
        assert!(!library.contains("YouTube", "b", &plain));
        let best = recipe(CliOverrides {
            quality: Some(crate::format::VideoQuality::Best),
            ..CliOverrides::default()
        });
        assert!(!library.contains("YouTube", "a", &best));
    }

    #[test]
    fn recording_the_same_key_replaces_and_remove_deletes() {
        let data_dir = tempfile::tempdir().unwrap();
        let plain = recipe(CliOverrides::default());
        record(data_dir.path(), entry("a", &plain)).unwrap();
        let mut moved = entry("a", &plain);
        moved.path = PathBuf::from("/elsewhere/a.mp4");
        record(data_dir.path(), moved.clone()).unwrap();
        record(data_dir.path(), entry("b", &plain)).unwrap();
        let library = Library::load(data_dir.path()).unwrap();
        assert_eq!(library.entries().len(), 2);
        assert_eq!(library.entries()[1].path, PathBuf::from("/m/b.mp4"));
        assert!(remove(data_dir.path(), &moved).unwrap());
        assert!(!remove(data_dir.path(), &moved).unwrap());
        assert_eq!(Library::load(data_dir.path()).unwrap().entries().len(), 1);
    }

    #[test]
    fn damaged_index_is_an_error_and_unknown_fields_are_ignored() {
        let data_dir = tempfile::tempdir().unwrap();
        fs::write(data_dir.path().join(LIBRARY_FILE), "{not json").unwrap();
        assert!(matches!(
            Library::load(data_dir.path()),
            Err(LibraryError::Damaged { .. })
        ));
        assert!(
            record(
                data_dir.path(),
                entry("a", &recipe(CliOverrides::default()))
            )
            .is_err()
        );
        fs::write(
            data_dir.path().join(LIBRARY_FILE),
            r#"{"version": 2, "entries": [{"platform": "X", "id": "1", "format": "mp3",
                "quality": "320", "path": "/m/1.mp3", "rating": 5}], "theme": "dark"}"#,
        )
        .unwrap();
        assert_eq!(Library::load(data_dir.path()).unwrap().entries().len(), 1);
    }
}

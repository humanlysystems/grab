//! Usage terms text and the acceptance record (spec §9).

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use thiserror::Error;
use toml_edit::DocumentMut;

/// Bump when the terms text changes in a way users must accept again.
pub const TERMS_VERSION: u32 = 1;

pub const TERMS_TEXT: &str = "\
Before you grab — only download what you're allowed to.

  ✓ Your own content, or content you have the owner's permission to save.
  ✓ Openly licensed or public-domain media, used as its licence allows.
  ✗ Not for re-uploading, reselling or redistributing other people's work,
    or getting around paywalls and private videos.
  ✗ Not a way around a platform's terms. Many sites forbid downloading.

You are responsible for how you use grab and the files it saves.
";

pub const TERMS_PROMPT: &str =
    "Only download content you own or have permission to use. Continue? [y/N] ";

pub const TERMS_REMINDER: &str =
    "reminder: only download content you own or have permission to use.";

pub const fn is_accepted(accepted_version: u32) -> bool {
    accepted_version >= TERMS_VERSION
}

/// `y` or `yes` in any case; everything else, including empty input, is no.
pub fn is_yes(answer: &str) -> bool {
    let answer = answer.trim();
    answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes")
}

#[derive(Debug, Error)]
#[error("could not save terms acceptance to {}: {reason}", path.display())]
pub struct TermsSaveError {
    pub path: PathBuf,
    pub reason: String,
}

/// Writes `terms_accepted_version` into the config file, keeping every other
/// key and comment (`toml_edit` preserves formatting). The file is replaced
/// atomically through a temporary file in the same directory, so the
/// desktop app never reads a half-written config.
pub fn record_acceptance(config_file: &Path) -> Result<(), TermsSaveError> {
    let fail = |reason: String| TermsSaveError {
        path: config_file.to_path_buf(),
        reason,
    };
    let existing = match fs::read_to_string(config_file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(fail(error.to_string())),
    };
    let mut document: DocumentMut = existing
        .parse()
        .map_err(|error: toml_edit::TomlError| fail(error.to_string()))?;
    document["terms_accepted_version"] = toml_edit::value(i64::from(TERMS_VERSION));

    let directory = match config_file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory).map_err(|error| fail(error.to_string()))?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(directory).map_err(|error| fail(error.to_string()))?;
    temporary
        .write_all(document.to_string().as_bytes())
        .map_err(|error| fail(error.to_string()))?;
    temporary
        .persist(config_file)
        .map_err(|error| fail(error.error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acceptance_threshold() {
        assert!(!is_accepted(0));
        assert!(is_accepted(TERMS_VERSION));
        assert!(is_accepted(TERMS_VERSION + 1));
    }

    #[test]
    fn yes_answers() {
        for answer in ["y", "Y", "yes", "YES\n", " yes "] {
            assert!(is_yes(answer), "{answer:?}");
        }
        for answer in ["", "n", "no", "yeah", "\n"] {
            assert!(!is_yes(answer), "{answer:?}");
        }
    }

    #[test]
    fn record_creates_missing_file_and_directories() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("nested/grab/config.toml");
        record_acceptance(&config_file).unwrap();
        assert_eq!(
            fs::read_to_string(&config_file).unwrap(),
            "terms_accepted_version = 1\n"
        );
    }

    #[test]
    fn record_keeps_other_keys_and_comments() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("config.toml");
        fs::write(
            &config_file,
            "# my settings\nformat = \"mp3\"\nterms_accepted_version = 0\n",
        )
        .unwrap();
        record_acceptance(&config_file).unwrap();
        let text = fs::read_to_string(&config_file).unwrap();
        assert!(text.contains("# my settings"));
        assert!(text.contains("format = \"mp3\""));
        assert!(text.contains("terms_accepted_version = 1"));
        assert!(!text.contains("terms_accepted_version = 0"));
    }

    #[test]
    fn record_refuses_to_overwrite_invalid_toml() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("config.toml");
        fs::write(&config_file, "format = ").unwrap();
        assert!(record_acceptance(&config_file).is_err());
        assert_eq!(fs::read_to_string(&config_file).unwrap(), "format = ");
    }
}

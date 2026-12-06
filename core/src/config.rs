//! The shared config file (spec §10).

use std::fmt::Display;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use thiserror::Error;
use toml::{Table, Value};

use crate::format::{AudioBitrate, Format, VideoQuality};
use crate::run_control::{Jobs, RateLimit, Retries};
use crate::subs::SubtitleLanguages;
use crate::template::Template;

/// Values read from the config file. `None` means the key is absent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileConfig {
    pub format: Option<Format>,
    pub quality: Option<VideoQuality>,
    pub bitrate: Option<AudioBitrate>,
    pub video_dir: Option<PathBuf>,
    pub audio_dir: Option<PathBuf>,
    pub platform_dirs: Option<bool>,
    pub single_name: Option<Template>,
    pub collection_name: Option<Template>,
    pub thumbnail: Option<bool>,
    pub tags: Option<bool>,
    pub normalize: Option<bool>,
    pub subs: Option<SubtitleLanguages>,
    pub skip_existing: Option<bool>,
    pub overwrite: Option<bool>,
    pub jobs: Option<Jobs>,
    pub limit_rate: Option<RateLimit>,
    pub retries: Option<Retries>,
    pub terms_accepted_version: u32,
    pub usage_reminder_every_launch: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadedConfig {
    pub values: FileConfig,
    /// One message per unknown key; printed as warnings by the front-end.
    pub warnings: Vec<String>,
}

/// Where to read the config from. An explicit `--config` file must exist; the
/// default file may be missing.
#[derive(Debug, Clone, Copy)]
pub enum ConfigSource<'a> {
    Default(&'a Path),
    Explicit(&'a Path),
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("config file not found: {}", .0.display())]
    Missing(PathBuf),
    #[error("cannot read config file {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("config file {} is not valid TOML: {message}", path.display())]
    Syntax { path: PathBuf, message: String },
    #[error("config key '{key}': {message}")]
    InvalidKey { key: String, message: String },
}

pub fn load_config(source: ConfigSource<'_>, home: &Path) -> Result<LoadedConfig, ConfigError> {
    let (path, must_exist) = match source {
        ConfigSource::Default(path) => (path, false),
        ConfigSource::Explicit(path) => (path, true),
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !must_exist => {
            return Ok(LoadedConfig::default());
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ConfigError::Missing(path.to_path_buf()));
        }
        Err(source) => {
            return Err(ConfigError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let config_directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    parse_config(&text, path, config_directory, home)
}

/// Parses config text. Relative paths inside it resolve against
/// `config_directory`; `~` and `~/` expand to `home`.
pub fn parse_config(
    text: &str,
    path: &Path,
    config_directory: &Path,
    home: &Path,
) -> Result<LoadedConfig, ConfigError> {
    let table: Table =
        toml::from_str(text).map_err(|error: toml::de::Error| ConfigError::Syntax {
            path: path.to_path_buf(),
            message: error.message().to_owned(),
        })?;
    let mut values = FileConfig::default();
    let mut warnings = Vec::new();
    for (key, value) in &table {
        let key = key.as_str();
        match key {
            "format" => values.format = Some(string_value(key, value)?),
            "quality" => values.quality = Some(string_value(key, value)?),
            "bitrate" => values.bitrate = Some(integer_value(key, value)?),
            "video_dir" => values.video_dir = Some(path_value(key, value, config_directory, home)?),
            "audio_dir" => values.audio_dir = Some(path_value(key, value, config_directory, home)?),
            "platform_dirs" => values.platform_dirs = Some(bool_value(key, value)?),
            "name" => values.single_name = Some(string_value(key, value)?),
            "collection_name" => values.collection_name = Some(string_value(key, value)?),
            "thumbnail" => values.thumbnail = Some(bool_value(key, value)?),
            "tags" => values.tags = Some(bool_value(key, value)?),
            "normalize" => values.normalize = Some(bool_value(key, value)?),
            "subs" => values.subs = Some(subs_value(key, value)?),
            "skip_existing" => values.skip_existing = Some(bool_value(key, value)?),
            "overwrite" => values.overwrite = Some(bool_value(key, value)?),
            "jobs" => values.jobs = Some(integer_value(key, value)?),
            "limit_rate" => values.limit_rate = Some(string_value(key, value)?),
            "retries" => values.retries = Some(integer_value(key, value)?),
            "terms_accepted_version" => values.terms_accepted_version = integer_value(key, value)?,
            "usage_reminder_every_launch" => {
                values.usage_reminder_every_launch = bool_value(key, value)?;
            }
            // Unknown keys are tolerated so an older CLI can read a config
            // written by a newer desktop app.
            _ => warnings.push(format!("unknown config key '{key}' ignored")),
        }
    }
    Ok(LoadedConfig { values, warnings })
}

fn invalid_key(key: &str, message: impl Display) -> ConfigError {
    ConfigError::InvalidKey {
        key: key.to_owned(),
        message: message.to_string(),
    }
}

/// String keys reuse the flag's `FromStr`, so config and flags validate
/// identically.
fn string_value<T>(key: &str, value: &Value) -> Result<T, ConfigError>
where
    T: FromStr,
    T::Err: Display,
{
    let text = value
        .as_str()
        .ok_or_else(|| invalid_key(key, "expected a string"))?;
    text.parse().map_err(|error| invalid_key(key, error))
}

/// Integer keys go through the same `FromStr` as their flags.
fn integer_value<T>(key: &str, value: &Value) -> Result<T, ConfigError>
where
    T: FromStr,
    T::Err: Display,
{
    let number = value
        .as_integer()
        .ok_or_else(|| invalid_key(key, "expected an integer"))?;
    number
        .to_string()
        .parse()
        .map_err(|error| invalid_key(key, error))
}

fn bool_value(key: &str, value: &Value) -> Result<bool, ConfigError> {
    value
        .as_bool()
        .ok_or_else(|| invalid_key(key, "expected true or false"))
}

fn subs_value(key: &str, value: &Value) -> Result<SubtitleLanguages, ConfigError> {
    let array = value
        .as_array()
        .ok_or_else(|| invalid_key(key, "expected an array of strings"))?;
    let tags = array
        .iter()
        .map(|item| {
            item.as_str()
                .ok_or_else(|| invalid_key(key, "expected an array of strings"))
        })
        .collect::<Result<Vec<&str>, _>>()?;
    SubtitleLanguages::from_tags(tags.iter().copied(), &tags.join(","))
        .map_err(|error| invalid_key(key, error))
}

fn path_value(
    key: &str,
    value: &Value,
    config_directory: &Path,
    home: &Path,
) -> Result<PathBuf, ConfigError> {
    let text = value
        .as_str()
        .ok_or_else(|| invalid_key(key, "expected a path string"))?;
    if text.is_empty() {
        return Err(invalid_key(key, "path is empty"));
    }
    Ok(expand_config_path(text, config_directory, home))
}

/// Only `~` and `~/…` are expanded; `~user` and environment variables are
/// left as written (spec §10.1).
fn expand_config_path(text: &str, config_directory: &Path, home: &Path) -> PathBuf {
    if text == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return home.join(rest);
    }
    let path = Path::new(text);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        config_directory.join(path)
    }
}

/// One key change: `Some` sets the value, `None` removes the key so its
/// default applies again.
pub type ConfigChange<'a> = (&'a str, Option<toml_edit::Item>);

#[derive(Debug, Error)]
#[error("cannot save config file {}: {reason}", path.display())]
pub struct ConfigWriteError {
    pub path: PathBuf,
    pub reason: String,
}

/// Applies `changes` to the config file, keeping every other key and comment
/// (`toml_edit` preserves formatting). `check` sees the new text first and
/// can refuse it; then nothing is written. The file is replaced atomically
/// through a temporary file in the same directory, so the CLI and the
/// desktop app never read a half-written config.
pub fn write_values(
    config_file: &Path,
    changes: &[ConfigChange<'_>],
    check: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(), ConfigWriteError> {
    let fail = |reason: String| ConfigWriteError {
        path: config_file.to_path_buf(),
        reason,
    };
    let existing = match fs::read_to_string(config_file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(fail(error.to_string())),
    };
    let mut document: toml_edit::DocumentMut = existing
        .parse()
        .map_err(|error: toml_edit::TomlError| fail(error.to_string()))?;
    for (key, value) in changes {
        match value {
            Some(value) => document[key] = value.clone(),
            None => drop(document.remove(key)),
        }
    }
    let text = document.to_string();
    check(&text).map_err(fail)?;

    let directory = match config_file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(directory).map_err(|error| fail(error.to_string()))?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(directory).map_err(|error| fail(error.to_string()))?;
    temporary
        .write_all(text.as_bytes())
        .map_err(|error| fail(error.to_string()))?;
    temporary
        .persist(config_file)
        .map_err(|error| fail(error.error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<LoadedConfig, ConfigError> {
        parse_config(
            text,
            Path::new("/cfg/config.toml"),
            Path::new("/cfg"),
            Path::new("/home/ana"),
        )
    }

    #[test]
    fn empty_file_is_all_defaults() {
        assert_eq!(parse("").unwrap(), LoadedConfig::default());
    }

    #[test]
    fn reads_every_key() {
        let loaded = parse(
            r#"
            format = "mp3"
            quality = "720"
            bitrate = 192
            video_dir = "~/Videos/mine"
            audio_dir = "music"
            platform_dirs = false
            name = "{title}"
            collection_name = "{index} {title}"
            thumbnail = false
            tags = false
            normalize = true
            subs = ["EN", "pt-br"]
            skip_existing = false
            overwrite = true
            jobs = 5
            limit_rate = "4M"
            retries = 0
            terms_accepted_version = 1
            usage_reminder_every_launch = true
            "#,
        )
        .unwrap();
        let values = loaded.values;
        assert!(loaded.warnings.is_empty());
        assert_eq!(values.format, Some(Format::Mp3));
        assert_eq!(values.quality, Some(VideoQuality::MaxShortSide(720)));
        assert_eq!(values.bitrate.map(AudioBitrate::kbps), Some(192));
        assert_eq!(
            values.video_dir.as_deref(),
            Some(Path::new("/home/ana/Videos/mine"))
        );
        assert_eq!(values.audio_dir.as_deref(), Some(Path::new("/cfg/music")));
        assert_eq!(values.platform_dirs, Some(false));
        assert_eq!(
            values.single_name.as_ref().map(Template::as_str),
            Some("{title}")
        );
        assert_eq!(
            values.subs.as_ref().map(SubtitleLanguages::as_slice),
            Some(&["en".to_owned(), "pt-BR".to_owned()][..])
        );
        assert_eq!(values.jobs.map(Jobs::get), Some(5));
        assert_eq!(
            values.limit_rate.and_then(RateLimit::bytes_per_second),
            Some(4 << 20)
        );
        assert_eq!(values.retries.map(Retries::get), Some(0));
        assert_eq!(values.terms_accepted_version, 1);
        assert!(values.usage_reminder_every_launch);
    }

    #[test]
    fn unknown_keys_warn() {
        let loaded = parse("theme = \"dark\"").unwrap();
        assert_eq!(loaded.warnings, ["unknown config key 'theme' ignored"]);
    }

    #[test]
    fn invalid_values_name_the_key() {
        let error = parse("jobs = 12").unwrap_err();
        assert_eq!(
            error.to_string(),
            "config key 'jobs': invalid jobs '12': expected an integer from 1 to 8"
        );
        assert!(matches!(
            parse("bitrate = \"320\""),
            Err(ConfigError::InvalidKey { .. })
        ));
        assert!(matches!(
            parse("name = \"/abs\""),
            Err(ConfigError::InvalidKey { .. })
        ));
    }

    #[test]
    fn syntax_error() {
        assert!(matches!(
            parse("format = "),
            Err(ConfigError::Syntax { .. })
        ));
    }

    #[test]
    fn missing_default_file_is_fine_missing_explicit_file_is_not() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("config.toml");
        let home = directory.path();
        assert_eq!(
            load_config(ConfigSource::Default(&missing), home).unwrap(),
            LoadedConfig::default()
        );
        assert!(matches!(
            load_config(ConfigSource::Explicit(&missing), home),
            Err(ConfigError::Missing(_))
        ));
    }

    #[test]
    fn writing_keeps_comments_and_removes_keys() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("config.toml");
        fs::write(&config_file, "# mine\nformat = \"mp3\" # keep\njobs = 2\n").unwrap();
        let changes = [("bitrate", Some(toml_edit::value(192))), ("jobs", None)];
        write_values(&config_file, &changes, |_| Ok(())).unwrap();
        assert_eq!(
            fs::read_to_string(&config_file).unwrap(),
            "# mine\nformat = \"mp3\" # keep\nbitrate = 192\n"
        );
    }

    #[test]
    fn a_refused_change_writes_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let config_file = directory.path().join("config.toml");
        let changes = [("jobs", Some(toml_edit::value(99)))];
        let error =
            write_values(&config_file, &changes, |_| Err("jobs too high".into())).unwrap_err();
        assert!(error.to_string().contains("jobs too high"));
        assert!(!config_file.exists());
    }
}

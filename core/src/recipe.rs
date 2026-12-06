//! The output recipe (spec §7.3): the settings that make two downloads of
//! the same item produce different files. Thumbnail and tag settings are
//! deliberately not part of it.

use sha2::{Digest, Sha256};

use crate::format::Format;
use crate::settings::Settings;
use crate::trim::TrimSpec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputRecipe {
    pub format: Format,
    /// `1080`/`best` for mp4, `320` for mp3.
    pub quality: String,
    /// Requested trim bounds in milliseconds, as given (not clamped).
    pub trim_ms: Option<(Option<u64>, Option<u64>)>,
    /// Subtitle tags for mp4; always empty for mp3.
    pub subs: Vec<String>,
    /// Loudness normalisation for mp3; always off for mp4.
    pub normalize: bool,
}

impl OutputRecipe {
    pub fn new(settings: &Settings, trim: Option<&TrimSpec>) -> Self {
        let (quality, subs, normalize) = match settings.format {
            Format::Mp4 => (
                settings.quality.to_string(),
                settings.subs.as_slice().to_vec(),
                false,
            ),
            Format::Mp3 => (settings.bitrate.to_string(), Vec::new(), settings.normalize),
        };
        Self {
            format: settings.format,
            quality,
            trim_ms: trim.map(|trim| (trim.start_ms(), trim.end_ms())),
            subs,
            normalize,
        }
    }

    /// Stable text form; changing it changes every key, so it is versioned.
    pub fn canonical(&self) -> String {
        let bound = |value: Option<u64>| value.map_or_else(String::new, |ms| ms.to_string());
        let trim = self.trim_ms.map_or_else(String::new, |(start, end)| {
            format!("{}-{}", bound(start), bound(end))
        });
        format!(
            "recipe1|{}|{}|trim={trim}|subs={}|normalize={}",
            self.format,
            self.quality,
            self.subs.join(","),
            u8::from(self.normalize)
        )
    }
}

/// Work folder name (spec §8.6): `<item>-<streams and recipe>`, both short
/// hex hashes. The item part finds partial downloads of the same item made
/// with other streams or settings.
pub fn work_key(platform: &str, id: &str, stream_ids: &[&str], recipe: &OutputRecipe) -> String {
    let item = short_hash(&[platform, id]);
    let output = short_hash(&[&stream_ids.join("+"), &recipe.canonical()]);
    format!("{item}-{output}")
}

fn short_hash(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hasher
        .finalize()
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FileConfig;
    use crate::settings::CliOverrides;

    fn settings(cli: CliOverrides) -> Settings {
        let locations = crate::locations::xdg_locations("/home/ana".into(), |_| None);
        Settings::resolve(cli, FileConfig::default(), &locations).unwrap()
    }

    #[test]
    fn mp4_recipe_ignores_mp3_settings_and_thumbnails() {
        let plain = OutputRecipe::new(&settings(CliOverrides::default()), None);
        assert_eq!(
            plain.canonical(),
            "recipe1|mp4|1080|trim=|subs=|normalize=0"
        );
        let no_thumbnail = OutputRecipe::new(
            &settings(CliOverrides {
                thumbnail: Some(false),
                ..CliOverrides::default()
            }),
            None,
        );
        assert_eq!(plain, no_thumbnail);
    }

    #[test]
    fn trim_and_subs_are_part_of_the_recipe() {
        let trim: TrimSpec = "-8:24".parse().unwrap();
        let recipe = OutputRecipe::new(
            &settings(CliOverrides {
                subs: Some("en,pt-BR".parse().unwrap()),
                ..CliOverrides::default()
            }),
            Some(&trim),
        );
        assert_eq!(
            recipe.canonical(),
            "recipe1|mp4|1080|trim=-504000|subs=en,pt-BR|normalize=0"
        );
    }

    #[test]
    fn work_key_changes_with_streams() {
        let recipe = OutputRecipe::new(&settings(CliOverrides::default()), None);
        let key = work_key("YouTube", "x", &["137", "140"], &recipe);
        assert_eq!(key.len(), 33);
        let other = work_key("YouTube", "x", &["137", "251"], &recipe);
        assert_ne!(key, other);
        assert_eq!(key[..16], other[..16]);
        assert_eq!(key, work_key("YouTube", "x", &["137", "140"], &recipe));
    }
}

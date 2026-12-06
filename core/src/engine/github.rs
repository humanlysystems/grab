//! yt-dlp releases from the official GitHub repository, over HTTPS only.

use std::borrow::Cow;
use std::time::Duration;

use serde::Deserialize;

use super::update::{Release, ReleaseAsset, ReleaseSource, UpdateError};

/// Newest stable release; GitHub leaves drafts and prereleases out of it.
const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";

/// Downloads are only taken from this repository's release assets. The
/// signature check guards the content; this guards against a release record
/// that points somewhere else.
const DOWNLOAD_PREFIX: &str = "https://github.com/yt-dlp/yt-dlp/releases/download/";

/// The yt-dlp standalone builds are about 35 MB.
const DOWNLOAD_LIMIT_BYTES: u64 = 256 * 1024 * 1024;
const RELEASE_JSON_LIMIT_BYTES: u64 = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(300);

pub struct GithubReleases {
    agent: ureq::Agent,
}

impl GithubReleases {
    pub fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(TIMEOUT))
            .user_agent(concat!("grab/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }

    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, UpdateError> {
        let network = |error: ureq::Error| UpdateError::Network(error.to_string());
        self.agent
            .get(url)
            .header(
                "Accept",
                "application/vnd.github+json, application/octet-stream",
            )
            .call()
            .map_err(network)?
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(network)
    }
}

impl Default for GithubReleases {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Deserialize)]
struct ReleaseJson<'a> {
    #[serde(borrow)]
    tag_name: Cow<'a, str>,
    #[serde(borrow)]
    assets: Vec<AssetJson<'a>>,
}

#[derive(Deserialize)]
struct AssetJson<'a> {
    #[serde(borrow)]
    name: Cow<'a, str>,
    #[serde(borrow)]
    browser_download_url: Cow<'a, str>,
}

impl ReleaseSource for GithubReleases {
    fn latest(&self) -> Result<Release, UpdateError> {
        let body = self.get(LATEST_RELEASE_URL, RELEASE_JSON_LIMIT_BYTES)?;
        parse_release(&body)
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
        if !url.starts_with(DOWNLOAD_PREFIX) {
            return Err(UpdateError::Network(format!(
                "refusing to download from {url}"
            )));
        }
        self.get(url, DOWNLOAD_LIMIT_BYTES)
    }
}

fn parse_release(body: &[u8]) -> Result<Release, UpdateError> {
    let json: ReleaseJson<'_> = serde_json::from_slice(body)
        .map_err(|error| UpdateError::Network(format!("unexpected release data: {error}")))?;
    // copy: the release outlives the response body; a few short strings once per update
    Ok(Release {
        tag: json.tag_name.into_owned(),
        assets: json
            .assets
            .into_iter()
            .map(|asset| ReleaseAsset {
                name: asset.name.into_owned(),
                url: asset.browser_download_url.into_owned(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::{GithubReleases, parse_release};
    use crate::engine::update::{ReleaseSource, UpdateError};

    #[test]
    fn release_json_keeps_tag_and_assets() {
        let body = br#"{"tag_name":"2026.12.06","prerelease":false,"assets":[
            {"name":"yt-dlp_macos","size":1,"browser_download_url":"https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.06/yt-dlp_macos"}
        ]}"#;
        let release = parse_release(body).unwrap();
        assert_eq!(release.tag, "2026.12.06");
        assert_eq!(release.assets[0].name, "yt-dlp_macos");
        assert!(release.assets[0].url.ends_with("/2026.12.06/yt-dlp_macos"));
    }

    #[test]
    fn downloads_outside_the_release_assets_are_refused() {
        let error = GithubReleases::new()
            .download("https://example.com/yt-dlp")
            .unwrap_err();
        assert!(matches!(error, UpdateError::Network(_)), "{error}");
    }
}

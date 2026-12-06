//! End-to-end checks of phases 1–3 (spec §3.5) through the real binary.
//! Every test points HOME at a temporary directory so the user's real
//! config is never read or written.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn grab(home: &Path) -> Command {
    let mut command = Command::cargo_bin("grab").expect("binary is built");
    command
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_VIDEOS_DIR")
        .env_remove("XDG_MUSIC_DIR")
        .env_remove("NO_COLOR")
        // An empty PATH keeps the machine's own engine programs out of the tests.
        .env("PATH", "");
    command
}

/// The data directory's `engine/` folder for a test home (spec §10.1).
fn engine_dir(home: &Path) -> std::path::PathBuf {
    let data_dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/grab")
    } else {
        home.join(".local/share/grab")
    };
    data_dir.join("engine")
}

/// A home directory and an explicit config file inside it.
fn home_with_config(contents: &str) -> (TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    fs::write(&config, contents).unwrap();
    (home, config)
}

const URL: &str = "https://www.youtube.com/watch?v=aQ7f-k2Lw0c";

#[test]
fn version_prints_and_exits_0() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .arg("--version")
        .assert()
        .code(0)
        .stdout(predicate::str::starts_with("grab 0.0.1"));
}

#[test]
fn no_sources_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .assert()
        .code(2)
        .stderr(predicate::str::contains("no sources given"));
}

#[test]
fn unknown_argument_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .arg("not-a-url-or-file")
        .assert()
        .code(2)
        .stderr("grab: not a URL or a readable file: not-a-url-or-file\n");
}

#[test]
fn quality_with_mp3_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .args(["-x", "-q", "720", URL])
        .assert()
        .code(2)
        .stderr("grab: --quality applies to mp4; use --bitrate for mp3\n");
}

#[test]
fn quiet_with_verbose_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .args(["--quiet", "-v", URL])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "--quiet and --verbose cannot be used together",
        ));
}

#[test]
fn doctor_with_sources_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .args(["--doctor", URL])
        .assert()
        .code(2)
        .stderr("grab: --doctor cannot be used with sources or download options\n");
}

#[test]
fn two_meta_flags_are_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .args(["--doctor", "--version"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("choose one of"));
}

#[test]
fn missing_explicit_config_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .args(["--config", "nope.toml", URL])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("config file not found"));
}

#[test]
fn invalid_config_value_is_a_usage_error() {
    let (home, config) = home_with_config("jobs = 12\n");
    grab(home.path())
        .arg("--config")
        .arg(&config)
        .arg(URL)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("config key 'jobs'"));
}

#[test]
fn link_file_with_invalid_utf8_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    let links = home.path().join("links.txt");
    fs::write(&links, [0xff, 0xfe, b'\n']).unwrap();
    grab(home.path())
        .arg(&links)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("is not valid UTF-8"));
}

#[test]
fn terms_not_accepted_without_terminal_exits_4() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path()).arg(URL).assert().code(4).stderr(
        "grab: usage terms not accepted. Run grab once in a terminal, or pass --accept-terms.\n",
    );
}

#[test]
fn piped_stdin_counts_as_not_interactive() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .arg("-")
        .write_stdin(format!("{URL}\n"))
        .assert()
        .code(4);
}

#[test]
fn accept_terms_alone_records_acceptance_and_exits_0() {
    let (home, config) = home_with_config("# mine\nformat = \"mp3\"\n");
    grab(home.path())
        .arg("--config")
        .arg(&config)
        .arg("--accept-terms")
        .assert()
        .code(0)
        .stderr("usage terms accepted (version 1)\n");
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("# mine") && text.contains("terms_accepted_version = 1"));
}

#[test]
fn default_config_location_is_used_without_flag() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path()).arg("--accept-terms").assert().code(0);
    // A second run finds the acceptance in the default location.
    grab(home.path())
        .arg(URL)
        .assert()
        .code(3)
        .stderr(predicate::str::contains("Run grab --doctor."));
}

#[test]
fn dry_run_does_not_save_acceptance() {
    let (home, config) = home_with_config("");
    grab(home.path())
        .arg("--config")
        .arg(&config)
        .args(["--dry-run", "--accept-terms", URL])
        .assert()
        .code(3);
    assert_eq!(fs::read_to_string(&config).unwrap(), "");
}

#[test]
fn accepted_run_without_engine_fails_preflight() {
    let (home, config) = home_with_config("terms_accepted_version = 1\n");
    grab(home.path())
        .arg("--config")
        .arg(&config)
        .arg(URL)
        .assert()
        .code(3)
        .stderr("grab: yt-dlp not found. Run grab --doctor.\n");
}

#[test]
fn version_shows_missing_engine_parts() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .arg("--version")
        .assert()
        .code(0)
        .stdout("grab 0.0.1 · yt-dlp not found · ffmpeg not found · deno not found\n");
}

#[test]
fn update_engine_with_download_options_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .args(["--update-engine", "--audio"])
        .assert()
        .code(2)
        .stderr("grab: --update-engine cannot be used with sources or download options\n");
}

#[test]
fn doctor_without_engine_exits_3() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .arg("--doctor")
        .assert()
        .code(3)
        .stderr(predicate::str::contains("✗ yt-dlp not found\n"))
        .stderr(predicate::str::contains("✓ no config at "))
        .stderr(predicate::str::contains("! usage terms not accepted"));
}

#[test]
fn doctor_with_invalid_config_exits_2_and_still_checks_the_engine() {
    let (home, config) = home_with_config("jobs = 12\n");
    grab(home.path())
        .arg("--doctor")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(2)
        .stderr(predicate::str::contains("✗ config key 'jobs'"))
        .stderr(predicate::str::contains("✗ deno not found\n"));
}

#[cfg(unix)]
mod with_fake_engine {
    use grabbr::engine::caps::Capability;
    use grabbr::engine::fake::FakeEngine;

    use super::*;

    #[test]
    fn doctor_with_a_good_engine_exits_0() {
        let (home, config) = home_with_config("terms_accepted_version = 1\n");
        FakeEngine::good()
            .install(&engine_dir(home.path()))
            .unwrap();
        grab(home.path())
            .arg("--doctor")
            .arg("--config")
            .arg(&config)
            .assert()
            .code(0)
            .stderr(predicate::str::contains(
                "✓ ffmpeg has the MP3 encoder (libmp3lame)\n",
            ))
            .stderr(predicate::str::contains("✓ video folder "))
            .stderr(predicate::str::contains(
                "✓ usage terms accepted (version 1)\n",
            ))
            .stderr(predicate::str::contains("✗").not());
    }

    #[test]
    fn version_shows_bundled_engine_versions() {
        let home = tempfile::tempdir().unwrap();
        FakeEngine::good()
            .install(&engine_dir(home.path()))
            .unwrap();
        grab(home.path())
            .arg("--version")
            .assert()
            .code(0)
            .stdout("grab 0.0.1 · yt-dlp 2026.12.06 · ffmpeg 7.1 · deno 2.3.1\n");
    }

    #[test]
    fn missing_capability_fails_preflight() {
        let (home, config) = home_with_config("terms_accepted_version = 1\n");
        let fake = FakeEngine {
            lacking: &[Capability::AacEncoder],
            ..FakeEngine::good()
        };
        fake.install(&engine_dir(home.path())).unwrap();
        grab(home.path())
            .arg("--config")
            .arg(&config)
            .arg(URL)
            .assert()
            .code(3)
            .stderr("grab: ffmpeg lacks the AAC encoder. Run grab --doctor.\n");
    }

    #[test]
    fn capability_of_another_format_is_not_needed() {
        let (home, config) = home_with_config("terms_accepted_version = 1\n");
        let fake = FakeEngine {
            lacking: &[Capability::Mp3Encoder],
            ..FakeEngine::good()
        };
        fake.install(&engine_dir(home.path())).unwrap();
        grab(home.path())
            .arg("--config")
            .arg(&config)
            .arg(URL)
            .assert()
            .code(3)
            .stderr("grab: downloading is not part of this build yet\n");
    }
}

#[test]
fn reminder_printed_unless_quiet() {
    let (home, config) =
        home_with_config("terms_accepted_version = 1\nusage_reminder_every_launch = true\n");
    grab(home.path())
        .arg("--config")
        .arg(&config)
        .arg(URL)
        .assert()
        .stderr(predicate::str::contains("reminder: only download content"));
    grab(home.path())
        .arg("--config")
        .arg(&config)
        .args(["--quiet", URL])
        .assert()
        .stderr(predicate::str::contains("reminder").not());
}

#[test]
fn unknown_config_key_warns() {
    let (home, config) = home_with_config("terms_accepted_version = 1\ntheme = \"dark\"\n");
    grab(home.path())
        .arg("--config")
        .arg(&config)
        .arg(URL)
        .assert()
        .stderr(predicate::str::contains(
            "warning: unknown config key 'theme' ignored",
        ));
}

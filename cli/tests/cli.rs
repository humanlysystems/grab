//! End-to-end checks of phases 1–3 (spec §3.5) through the real binary.
//! Every test points HOME at a temporary directory so the user's real
//! config is never read or written. On Windows HOME does not move the default
//! folders, so no test there writes to the default config location.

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
/// Only the fake-engine tests use it, and those run shell scripts, so Unix only.
#[cfg(unix)]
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
/// The CLI's own version, read from Cargo.toml so a version bump never breaks
/// the `--version` tests.
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[test]
fn version_prints_and_exits_0() {
    let home = tempfile::tempdir().unwrap();
    grab(home.path())
        .arg("--version")
        .assert()
        .code(0)
        .stdout(predicate::str::starts_with(format!("grab {VERSION}")));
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

// Windows finds the default config through the Known Folder API, which ignores
// HOME, so on Windows this test would write the real user's config and change
// what every later test reads.
#[test]
#[cfg(unix)]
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
        .stdout(format!(
            "grab {VERSION} · yt-dlp not found · ffmpeg not found · deno not found\n"
        ));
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
            .stdout(format!(
                "grab {VERSION} · yt-dlp 2026.12.06 · ffmpeg 7.1 · deno 2.3.1\n"
            ));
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

    const CLIP_ONE: &str = r#"{"_type": "video", "id": "clip1", "title": "Clip one",
        "uploader": "Ana", "duration": 30, "extractor_key": "Vimeo",
        "webpage_url": "https://v.example/clip1",
        "formats": [
            {"format_id": "v1", "vcodec": "avc1.64001f", "acodec": "none", "width": 1280, "height": 720},
            {"format_id": "a1", "vcodec": "none", "acodec": "mp4a.40.2", "abr": 128}
        ]}"#;
    const CLIP_TWO: &str = r#"{"_type": "video", "id": "clip2", "title": "Clip two",
        "uploader": "Ana", "duration": 40, "extractor_key": "Vimeo",
        "webpage_url": "https://v.example/clip2",
        "formats": [{"format_id": "c1", "vcodec": "avc1", "acodec": "mp4a.40.2", "width": 640, "height": 360}]}"#;
    const ALBUM: &str = r#"{"_type": "playlist", "title": "Sets", "extractor_key": "VimeoAlbum",
        "entries": [
            {"_type": "url", "ie_key": "Vimeo", "id": "clip1", "url": "https://v.example/clip1"},
            {"_type": "url", "ie_key": "Vimeo", "id": "clip2", "url": "https://v.example/clip2"}
        ]}"#;

    /// An accepted config, a fake engine serving three pages, and an
    /// output folder inside the test home.
    fn ready_home() -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
        let (home, config) = home_with_config("terms_accepted_version = 1\n");
        let fake = FakeEngine {
            sites: &[("clip1", CLIP_ONE), ("clip2", CLIP_TWO), ("album", ALBUM)],
            ..FakeEngine::good()
        };
        fake.install_with_sites(&engine_dir(home.path())).unwrap();
        let output = home.path().join("out");
        (home, config, output)
    }

    fn grab_with(home: &Path, config: &Path, output: &Path) -> Command {
        let mut command = grab(home);
        command.arg("--config").arg(config).arg("-o").arg(output);
        command
    }

    #[test]
    fn downloads_one_video_into_the_download_folder() {
        let (home, config, output) = ready_home();
        let saved = output.join("Ana – Clip one [clip1].mp4");
        grab_with(home.path(), &config, &output)
            .arg("https://v.example/clip1")
            .assert()
            .code(0)
            .stderr(predicate::str::contains(format!(
                "✓ saved {}",
                saved.display()
            )))
            .stderr(predicate::str::contains(
                "warning: Clip one: no cover image",
            ))
            .stderr(predicate::str::contains("done 1 · skipped 0 · failed 0"));
        assert_eq!(fs::read(&saved).unwrap(), b"media");
    }

    #[test]
    fn downloads_mp3_with_loudness_normalisation() {
        let (home, config, output) = ready_home();
        grab_with(home.path(), &config, &output)
            .args(["-x", "--normalize", "-n", "{title}"])
            .arg("https://v.example/clip1")
            .assert()
            .code(0);
        assert!(output.join("Clip one.mp3").is_file());
    }

    #[test]
    fn collection_items_duplicates_and_collisions() {
        let (home, config, output) = ready_home();
        fs::create_dir_all(output.join("Sets")).unwrap();
        fs::write(output.join("Sets/1 – Clip one.mp4"), b"old").unwrap();
        grab_with(home.path(), &config, &output)
            .args(["https://v.example/album", "https://v.example/clip2"])
            .assert()
            .code(0)
            .stderr(predicate::str::contains("Sets/1 – Clip one (2).mp4"))
            .stderr(predicate::str::contains("Sets/2 – Clip two.mp4"))
            .stderr(predicate::str::contains("↷ skipped (duplicate) Clip two"));
        assert_eq!(
            fs::read(output.join("Sets/1 – Clip one.mp4")).unwrap(),
            b"old"
        );
    }

    #[test]
    fn second_run_skips_items_in_the_library() {
        let (home, config, output) = ready_home();
        let run = || {
            let mut command = grab_with(home.path(), &config, &output);
            command.arg("https://v.example/clip1");
            command
        };
        run().assert().code(0);
        run()
            .assert()
            .code(0)
            .stderr(predicate::str::contains("↷ skipped (in library) Clip one"));
        // Deleting the file does not matter: the library still lists it.
        fs::remove_dir_all(&output).unwrap();
        run()
            .assert()
            .code(0)
            .stderr(predicate::str::contains("in library"));
        run()
            .arg("--no-skip-existing")
            .assert()
            .code(0)
            .stderr(predicate::str::contains("✓ saved"));
    }

    #[test]
    fn overwrite_replaces_an_existing_file() {
        let (home, config, output) = ready_home();
        let target = output.join("Ana – Clip one [clip1].mp4");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"old").unwrap();
        grab_with(home.path(), &config, &output)
            .args(["--overwrite", "https://v.example/clip1"])
            .assert()
            .code(0);
        assert_eq!(fs::read(&target).unwrap(), b"media");
    }

    #[test]
    fn symbolic_link_in_the_way_fails_the_item() {
        let (home, config, output) = ready_home();
        let elsewhere = tempfile::tempdir().unwrap();
        fs::create_dir_all(&output).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), output.join("sub")).unwrap();
        grab_with(home.path(), &config, &output)
            .args(["-n", "sub/{title}", "https://v.example/clip1"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains("symbolic link"));
        assert!(fs::read_dir(elsewhere.path()).unwrap().next().is_none());
    }

    #[test]
    fn trim_with_two_items_is_a_usage_error() {
        let (home, config, output) = ready_home();
        grab_with(home.path(), &config, &output)
            .args(["--trim", "1-5", "https://v.example/album"])
            .assert()
            .code(2)
            .stderr("grab: --trim needs exactly one item; got 2\n");
        assert!(!output.exists());
    }

    #[test]
    fn failed_items_exit_1_and_the_rest_still_download() {
        let (home, config, output) = ready_home();
        let links = home.path().join("links.txt");
        fs::write(
            &links,
            "not a link\nhttps://v.example/clip1\nhttps://v.example/secret\n",
        )
        .unwrap();
        grab_with(home.path(), &config, &output)
            .arg(&links)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("line 1 is not a URL: not a link"))
            .stderr(predicate::str::contains(
                "✗ failed: https://v.example/secret: Private video",
            ))
            .stderr(predicate::str::contains("done 1 · skipped 0 · failed 2"));
    }

    fn json_events(stdout: &[u8]) -> Vec<serde_json::Value> {
        std::str::from_utf8(stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn names_for(events: &[serde_json::Value], item: &str) -> Vec<String> {
        events
            .iter()
            .filter(|event| event["item"] == item)
            .map(|event| event["event"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn json_stream_follows_the_event_order() {
        let (home, config, output) = ready_home();
        let links = home.path().join("links.txt");
        fs::write(
            &links,
            "not a link\nhttps://v.example/clip1\nhttps://v.example/secret\n",
        )
        .unwrap();
        let result = grab_with(home.path(), &config, &output)
            .arg("--json")
            .arg(&links)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("done 1 · skipped 0 · failed 2"));
        let events = json_events(&result.get_output().stdout);
        assert!(events.iter().all(|event| event["v"] == 1));
        assert!(
            events
                .iter()
                .all(|event| event["ts"].as_str().unwrap().ends_with('Z'))
        );

        assert_eq!(names_for(&events, "1"), ["failed"]);
        let invalid = events.iter().find(|event| event["item"] == "1").unwrap();
        assert_eq!(invalid["code"], "invalid_source");

        let clip = names_for(&events, "2");
        assert_eq!(clip.first().map(String::as_str), Some("resolved"));
        assert_eq!(clip.get(1).map(String::as_str), Some("started"));
        assert_eq!(clip.last().map(String::as_str), Some("done"));
        assert_eq!(clip.iter().filter(|name| *name == "done").count(), 1);
        let done = events
            .iter()
            .find(|event| event["event"] == "done")
            .unwrap();
        let saved = output.join("Ana – Clip one [clip1].mp4");
        assert_eq!(done["path"], saved.to_str().unwrap());

        assert_eq!(names_for(&events, "3"), ["failed"]);
        let summary = events.last().unwrap();
        assert_eq!(summary["event"], "summary");
        assert_eq!(summary["item"], serde_json::Value::Null);
        assert_eq!(
            (summary["done"].as_u64(), summary["failed"].as_u64()),
            (Some(1), Some(2))
        );
    }

    #[test]
    fn dry_run_json_has_only_plan_events() {
        let (home, config, output) = ready_home();
        let result = grab_with(home.path(), &config, &output)
            .args(["--dry-run", "--json", "https://v.example/clip1"])
            .assert()
            .code(0);
        let events = json_events(&result.get_output().stdout);
        let names: Vec<&str> = events
            .iter()
            .map(|event| event["event"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["resolved", "summary"]);
        assert_eq!(events[1]["planned"], 1);
        assert_eq!(
            (events[1]["done"].as_u64(), events[1]["bytes"].as_u64()),
            (Some(0), Some(0))
        );
        assert!(!output.exists());
    }

    #[test]
    fn usage_error_after_resolution_writes_no_json() {
        let (home, config, output) = ready_home();
        grab_with(home.path(), &config, &output)
            .args(["--json", "--trim", "1-5", "https://v.example/album"])
            .assert()
            .code(2)
            .stdout("");
    }

    #[test]
    fn dry_run_plans_without_writing() {
        let (home, config, output) = ready_home();
        grab_with(home.path(), &config, &output)
            .args(["--dry-run", "https://v.example/clip1"])
            .assert()
            .code(0)
            .stderr(predicate::str::contains(
                "Clip one · 0:30 · 720p · unknown → ",
            ))
            .stderr(predicate::str::contains("planned 1"));
        assert!(!output.exists());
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
            .code(1)
            .stderr(predicate::str::contains("✗ failed: "));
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

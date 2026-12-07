# grab

grab saves a video as MP4 or its audio as MP3 from a link you paste. It comes as a desktop app for macOS, Windows and Linux, a command-line tool, and a Rust library.

grab is for media you are allowed to keep: your own uploads, recordings you have the owner's permission to save, and openly licensed or public-domain works. It does not get around paywalls, logins, private videos or DRM.

## Desktop app

On Windows 10 and 11 (x64 and ARM64), install grab from the [Microsoft Store](https://apps.microsoft.com/detail/9NXZGW5L94FJ).

For macOS and Linux, download the installer for your system from the [Releases](https://github.com/humanlysystems/grab/releases) page:

| System | File |
|---|---|
| macOS, Apple silicon | `grab_<version>_aarch64.dmg` |
| macOS, Intel | `grab_<version>_x64.dmg` |
| Linux, x86-64 | `grab_<version>_amd64.AppImage`, `.deb` or `.rpm` |
| Linux, ARM64 | `grab_<version>_aarch64.AppImage`, `.deb` or `.rpm` |

The download engine is inside the app, so there is nothing else to install.

Paste a link into the box, or drop a link or a `.txt` file of links onto the window. grab shows the title, length and size before anything is saved. Pick MP4 or MP3 and a quality, optionally trim to a start and end time, and press Grab.

- **Queue** shows running, waiting, failed and finished downloads. Pause all, resume all, or cancel one.
- **Library** lists everything grab has saved. Right-click an entry to show it in the folder or remove it.
- **Settings** holds the default format, quality, bitrate, folders, file name template, number of parallel downloads, and a Light, Dark or System theme.
- With **Watch clipboard for links** on, a link you copied is looked up as soon as you switch to grab.
- The menu bar (macOS) or tray icon (Windows, Linux) opens a small window with the queue.

The first launch shows the usage terms. Downloads start only after you accept them.

## Command-line tool

Download the archive for your system from the [Releases](https://github.com/humanlysystems/grab/releases) page, unpack it and put `grab` on your `PATH`:

| System | File |
|---|---|
| macOS, Apple silicon | `grab-<version>-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `grab-<version>-x86_64-apple-darwin.tar.gz` |
| Windows, x64 | `grab-<version>-x86_64-pc-windows-msvc.zip` |
| Windows, ARM64 | `grab-<version>-aarch64-pc-windows-msvc.zip` |
| Linux, x86-64 | `grab-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux, ARM64 | `grab-<version>-aarch64-unknown-linux-gnu.tar.gz` |

Each archive has a `.sha256` file next to it. Or build it from source with Rust 1.89 or newer:

```bash
cargo install --git https://github.com/humanlysystems/grab grab
```

The CLI uses `yt-dlp`, `ffmpeg`, `ffprobe` and `deno`. It looks in grab's data folder first, then on your `PATH`. `grab --update-engine` installs yt-dlp into the data folder; install ffmpeg and deno with your package manager, for example `brew install ffmpeg deno`. Then check that grab finds everything:

```bash
grab --update-engine
grab --doctor
```

Examples:

```bash
grab <link>                              # MP4, up to 1080p
grab -x <link>                           # MP3, 320 kbps
grab -q 720 -o ~/Videos/talks links.txt  # every link in a file, 720p, into one folder
grab --trim 1:30-4:05 <link>
grab --items 1-5,8 <playlist-link>       # some items of a playlist
pbpaste | grab -                         # links from standard input
grab --json <link>                       # one JSON event per line, for scripts
```

`grab --help` lists every option. The full behaviour, including exit codes and the JSON events, is in [the CLI specification](docs/specs/cli-spec.md).

`grab --update-engine` installs the newest official `yt-dlp` into grab's own data folder, after checking its signature against the yt-dlp release key that ships inside grab. grab prefers that copy to the one on your `PATH`.

## Configuration

The CLI and the desktop app share one settings file, one library and one terms record:

| System | Settings file |
|---|---|
| macOS | `~/Library/Application Support/grab/config.toml` |
| Windows | `%APPDATA%\grab\config.toml` |
| Linux | `~/.config/grab/config.toml` |

```toml
format = "mp4"
quality = "1080"
bitrate = 320
video_dir = "~/Movies/grab"
audio_dir = "~/Music/grab"
name = "{uploader} - {title} [{id}].{ext}"
jobs = 3
```

A command-line flag overrides the file for one run. Every key is listed in [section 10 of the specification](docs/specs/cli-spec.md#10-configuration).

## Rust library

The core is published as [`grabbr`](https://crates.io/crates/grabbr). The CLI and the desktop app are thin front-ends over it.

```bash
cargo add grabbr
```

## How it works

grab runs [yt-dlp](https://github.com/yt-dlp/yt-dlp) to read a page and fetch the media, and [ffmpeg](https://ffmpeg.org) to merge, convert, trim and tag it. yt-dlp's own config files and plugins are ignored, and the engine receives no proxy or cookie settings from your environment. grab has no telemetry. It contacts the sites in the links you give it and, when you update the engine, GitHub.

## Building from source

```bash
git clone https://github.com/humanlysystems/grab
cd grab
cargo test --workspace
cargo install tauri-cli --version "^2" --locked
cd desktop && cargo tauri dev
```

Linux also needs the WebKitGTK and GTK development packages listed in the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/).

## Using grab responsibly

You are responsible for what you download and what you do with it. Download only your own content, content you have the owner's permission to save, or media whose licence allows it. Many sites forbid downloading in their terms of service. Do not use grab to re-upload, resell or redistribute other people's work.

## Licence

grab is licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

The desktop installers include separate programs under their own licences: yt-dlp (Unlicense), ffmpeg and ffprobe (GPL, built by [BtbN](https://github.com/BtbN/FFmpeg-Builds) and [martin-riedl.de](https://ffmpeg.martin-riedl.de)) and Deno (MIT).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in grab, as defined in the Apache-2.0 license, is dual licensed as above, without any additional terms or conditions.

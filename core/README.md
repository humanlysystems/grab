# grabbr

Core library of **grab**, a tool that downloads videos and audio from web
pages and saves them as MP4 or MP3.

The `grab` command-line tool and the grab desktop app are thin front-ends
over this crate. Their shared behaviour is specified in
[`docs/specs/cli-spec.md`](https://github.com/humanlysystems/grab/blob/master/docs/specs/cli-spec.md).

## What it contains

The crate implements the whole contract of that specification. The front-ends
only parse arguments and draw output.

| Module | What it does |
|---|---|
| `source`, `resolve` | Read URLs, comma lists, link files and stdin; resolve them into a queue of items |
| `format`, `items`, `trim`, `subs`, `run_control` | Parse and check option values: format, quality, bitrate, `--items`, `--trim`, subtitles, jobs, rate, retries |
| `template`, `paths`, `reserve` | Render file names from templates, keep paths safe on every OS, and pick a free name |
| `run`, `pipeline`, `select` | Choose streams, download, merge, convert, trim, tag, and report progress as events |
| `engine` | Find and check yt-dlp, ffmpeg, ffprobe and deno; update yt-dlp after verifying its signed checksums |
| `library` | The index of finished downloads, used to skip items that were already saved |
| `config`, `settings`, `terms` | The shared `config.toml`, the resolved settings, and the usage-terms record |
| `events_json` | The newline-delimited JSON events of `grab --json` |

Downloading runs yt-dlp and ffmpeg as subprocesses. The crate does not bundle
them; `engine` finds them in grab's data folder or on `PATH`.

## Example

```rust
use grabbr::format::VideoQuality;
use grabbr::items::ItemRanges;
use grabbr::source::split_comma_list;
use grabbr::trim::TrimSpec;

let quality: VideoQuality = "720".parse()?;
let trim: TrimSpec = "1:30-4:05".parse()?;
let items: ItemRanges = "1-5,8".parse()?;
assert!(items.contains(8) && !items.contains(6));
assert_eq!(split_comma_list("https://a.example/1, https://b.example/2").len(), 2);
```

Expect breaking changes before 1.0.

## Use

Only download content you own or have permission to use.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this crate, as defined in the Apache-2.0 license,
is dual licensed as above, without any additional terms or conditions.

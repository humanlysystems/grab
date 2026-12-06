# grabbr

Core library of **grab**, a tool that downloads videos and audio from sites
such as YouTube, TikTok, Instagram and Vimeo and saves them as MP4 or MP3.

The `grab` command-line tool and the grab desktop app are thin front-ends
over this crate. Their shared behaviour is specified in
[`docs/specs/cli-spec.md`](https://github.com/humanlysystems/grab/blob/master/docs/specs/cli-spec.md).

## Status

Early. This release contains the input side of that contract:

- output format, video quality and MP3 bitrate values
- source parsing: URLs, comma lists, link files, stdin
- name templates with path sanitising and length limits
- `--trim`, `--items`, `--subs`, rate, jobs and retries values
- the shared `config.toml` and the usage-terms acceptance record

Downloading arrives in later releases. Expect breaking changes before 1.0.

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

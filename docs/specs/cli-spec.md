# grab CLI — parameter specification

- **Status:** Frozen
- **Date:** 2026-12-06
- **Applies to:** the `grab` command-line tool, CLI contract version 1

This document fixes the command-line contract of `grab`: arguments, flags, defaults, validation, output, configuration and exit codes. It does not prescribe internal code structure. When this spec and the code disagree, the spec is right until the spec is changed.

Words used with fixed meaning:

- **source** — one command-line argument, link-file line or stdin line naming something to download.
- **item** — one video or track that a source resolves to. A playlist source resolves to many items.
- **run** — one invocation of `grab`.
- **usage error** — exit code 2 (§12).

---

## 1. Context

`grab` downloads videos and audio from web pages and saves them as **MP4** (video) or **MP3** (audio).

### 1.1 Components

| Component | Form | Distribution |
|---|---|---|
| Core | Rust library crate `grabbr` | crates.io |
| CLI | Rust binary, command name `grab` | GitHub releases of this repository |
| Desktop app | Tauri app for macOS, Windows, Linux | GitHub releases of this repository |

Every behaviour in this spec is implemented in the core. The CLI parses arguments and renders output only. The CLI and the desktop app share one config file (§10), one data directory with the library index (§7.3), and one terms-acceptance record (§9).

### 1.2 Engine

- The core downloads through an `Extractor` trait. Version 1 has one implementation, built on an **engine bundle** run as subprocesses:

  | Engine part | Purpose |
  |---|---|
  | yt-dlp (standalone build) | site extraction and transfer |
  | ffmpeg | merging, conversion, trimming, tagging, loudness |
  | ffprobe | stream inspection |
  | Deno | JavaScript runtime that yt-dlp needs for full YouTube support |

- Users never need Python installed. The standalone yt-dlp build bundles its own runtime. grab uses yt-dlp's folder build on every system (the release zip for the system, such as `yt-dlp_linux.zip`, unpacked into `engine/yt-dlp-folder/`): the single-file build unpacks its libraries into a new temporary folder on every run, and virus scanners check each of them before they load, which made every start on macOS take about 20 seconds. The Linux desktop packages carry the zip itself, because the AppImage tool fails on the folder build's own libraries, and the app unpacks it into `engine/yt-dlp-folder/` on first launch.
- No flag, config key or output field exposes yt-dlp or ffmpeg options. The engine can be replaced without changing this contract.
- **Isolation:** yt-dlp's own user and system config files and its external plugins must not affect grab. grab disables their discovery and sets every engine option this contract depends on explicitly. Engine subprocesses do not inherit proxy, cookie or engine-override environment variables; they receive only the variables needed to locate executables and run on the OS.

## 2. Synopsis and argument grammar

```
grab [OPTIONS] <SOURCE>...
grab [OPTIONS] --accept-terms [<SOURCE>...]
grab --doctor | --update-engine | --help | --version
```

At least one `<SOURCE>` is required unless a meta flag (§11) is given.

Grammar rules:

1. Long options take values as `--name=value` or `--name value`. Short options take values as `-q 720` or `-q720`.
2. A value-taking option consumes the next argument even if it starts with `-` (so `--trim -8:24` works).
3. Exception: `--subs` takes a value **only** in the form `--subs=LIST`. Bare `--subs` never consumes the next argument.
4. Short switches without values may be clustered: `-xv` equals `-x -v`.
5. `--` ends option parsing; every later argument is a source.
6. **Last one wins.** When an option or a switch pair (e.g. `--tags` / `--no-tags`) is given more than once, the last occurrence decides. Every occurrence is still validated; one invalid value is a usage error even if a later one is valid. `-x` counts as `--format mp3` at its position.
7. Repeating the same switch is harmless.
8. At most one of `--doctor`, `--update-engine`, `--help`, `--version` may be given. `--help` and `--version` win over every other rule and always exit 0.

## 3. Sources

### 3.1 Forms

| Form | Example | Recognised when |
|---|---|---|
| URL | `grab https://youtu.be/aQ7f-k2Lw0c` | argument starts with `http://` or `https://` (case-insensitive) |
| Comma list of URLs | `grab https://a.example/1,https://b.example/2` | positional argument only; see §3.2 |
| Link file | `grab links.txt` | argument does not start with `http(s)://`, is not `-`, and names an existing regular file |
| Standard input | `pbpaste \| grab -` | argument is exactly `-` |

A URL must parse as an absolute `http` or `https` URL with a non-empty host. A positional argument that is none of the forms above, or a URL that fails this check, is a usage error: `not a URL or a readable file: <arg>`.

Several sources may be combined: `grab url1 links.txt url2`.

### 3.2 Comma lists (positional arguments only)

1. Split the argument on every `,`.
2. Trim whitespace from each piece. Drop empty pieces.
3. If at least two pieces remain and **every** piece starts with `http://` or `https://`, each piece is a separate URL.
4. Otherwise the whole argument, trimmed, is one URL.

A real URL that contains `,http` would be split by this rule. To pass such a URL unsplit, put it in a link file or pipe it to `-`; link-file and stdin lines are never comma-split.

### 3.3 Link files and standard input

- All link files and stdin are read completely and checked as UTF-8 **before** any network access. One leading byte-order mark is ignored. An unreadable file, a read error or invalid UTF-8 is a usage error.
- Each line is trimmed. Blank lines and lines whose first character is `#` are skipped.
- Each remaining line is exactly one URL. Lines are not comma-split.
- A line that is not a valid URL (§3.1) does not stop the run. It becomes an item that fails with code `invalid_source`.
- `-` may appear at most once. `-` while stdin is a terminal is a usage error: `stdin is a terminal; pipe links into grab -`.

### 3.4 Resolution, order and duplicates

- Each URL is resolved by the core into zero or more items. Playlist, channel and profile URLs (together: **collections**) expand to their items in the order the engine lists them.
- Items are queued in the order their sources appear on the command line.
- `--items` (§7.1) is applied to each collection before duplicate removal.
- Two items are **duplicates** when platform and platform video ID are equal. The first occurrence is kept, including its playlist metadata; later ones are skipped with reason `duplicate`.
- A collection with no items prints a warning and contributes nothing.
- An unsupported URL fails with `unsupported_url`. A live stream in progress or an upcoming broadcast fails with `unavailable`. A finished recording of a stream is an ordinary item.

### 3.5 Run phases

A run proceeds in this order. Each phase can end the run with the exit code shown.

| # | Phase | Network | Ends with |
|---|---|---|---|
| 1 | Parse arguments; read config; read link files and stdin; check template syntax and flag combinations (§13) | no | 2 |
| 2 | Terms check (§9) | no | 4 |
| 3 | Engine preflight (§11.2) | no | 3 |
| 4 | Resolve every source into items; apply `--items`, duplicates, live-stream rules | yes | — |
| 5 | Item-dependent checks: `--trim` item count (§6.1) | no | 2 |
| 6 | Library skip, path planning, downloading, processing | yes | 0, 1 or 130 |

- In `--json` mode, events from phase 4 are held back until phase 5 passes. If phase 5 fails, no JSON is written.
- A usage error in phase 5 means no media was downloaded; resolution requests to the sites may already have happened.

## 4. Output format

| Flag | Argument | Default | Rules |
|---|---|---|---|
| `-f`, `--format` | `mp4` \| `mp3` | `mp4` | |
| `-x`, `--audio` | — | — | Same as `--format mp3` at its position. |
| `-q`, `--quality` | `best`, `2160`, `1440`, `1080`, `720`, `480`, `360` | `1080` | mp4 only (§4.1). |
| `-b`, `--bitrate` | `320`, `256`, `192`, `128` | `320` | mp3 only, kbps, constant bitrate (§4.2). |

### 4.1 Video stream selection (mp4)

1. **Size** of a video stream = `min(width, height)` after display rotation. Streams with unknown width or height are not considered.
2. Only streams whose codec is H.264, HEVC, AV1 or VP9 are considered.
3. **Target size:** `best` → the largest available size. A number → the largest available size ≤ that number; if every available size is larger, the smallest available size.
4. Among streams of the target size, pick by, in order: codec H.264 > HEVC > AV1 > VP9; SDR before HDR; higher frame rate; higher bitrate; then the lexicographically smallest engine stream ID. An unknown value ranks after every known value.
5. **Playable everywhere:** after the transfer, the video's codec is read from the downloaded file. H.264 is copied unchanged. HEVC is copied and tagged `hvc1`, the tag QuickTime and iOS need to play it. Any other codec (VP9, AV1, or one the file does not name) is converted to H.264 (`libx264`, CRF 20, preset `veryfast`, 8-bit 4:2:0), so the MP4 opens in QuickTime, Finder and iOS previews, and the Windows Media Player and Photos apps. The conversion keeps the selected size and frame rate; it takes extra time and loses a little quality.
6. **Audio stream:** the original-language track if the site marks one, else the site's default track, else any; then higher bitrate; then smallest stream ID. If the selected audio is not AAC, it is converted to AAC at 192 kbps.
7. A source with video but no audio is saved as silent MP4. No audio is invented.

MP4 item failures:

| Case | Code |
|---|---|
| No video stream at all (e.g. a SoundCloud track) | `missing_stream` |
| Video exists only in codecs outside rule 2 | `unsupported_media` |
| Only DRM-protected streams exist | `drm_protected` |

### 4.2 Audio (mp3)

- Audio stream selection follows §4.1 rule 6 without the AAC step.
- The stream is decoded, processed (trim, then loudness; §6) and encoded **once** to MP3 at the requested constant bitrate, 48 kHz.
- If the engine reports a numeric source audio bitrate lower than `--bitrate`, a warning is printed: `source audio is <n> kbps; <m> kbps output adds no quality` (`<n>` rounded to an integer). No warning if the source bitrate is unknown.
- No audio stream: `missing_stream`. DRM only: `drm_protected`.

## 5. Destination and naming

| Flag | Argument | Default | Rules |
|---|---|---|---|
| `-o`, `--download-to` | directory | per format (§5.1) | Used for both formats in this run. Created if missing. Relative paths are resolved against the current directory. |
| `-n`, `--name` | template | §5.2 | Replaces both default templates for this run. |
| `--overwrite` / `--no-overwrite` | — | off | §5.4 |

### 5.1 Default directories

| OS | MP4 | MP3 |
|---|---|---|
| macOS | `~/Movies/grab` | `~/Music/grab` |
| Windows | Known Folder *Videos* `\grab` | Known Folder *Music* `\grab` |
| Linux | `$XDG_VIDEOS_DIR/grab`, else `~/Videos/grab` | `$XDG_MUSIC_DIR/grab`, else `~/Music/grab` |

An empty or relative XDG value is ignored (the `else` path is used).

Files are saved directly in the directory, at the path the template (§5.2) renders. grab creates no per-site subfolders.

### 5.2 Templates

Default templates:

| Item kind | Template |
|---|---|
| Not from a collection | `{uploader} – {title} [{id}].{ext}` |
| From a collection | `{playlist}/{index} – {title}.{ext}` |

Tokens:

| Token | Value |
|---|---|
| `{title}` | item title |
| `{uploader}` | channel or account display name; `unknown` if absent |
| `{id}` | platform video ID |
| `{platform}` | site display name: `YouTube`, `TikTok`, `Instagram`, `Vimeo`, `X` or `SoundCloud`; for any other site, the engine's site name with its first letter upper-cased |
| `{date}` | upload date `YYYY-MM-DD`; `unknown-date` if absent |
| `{playlist}` | collection title; empty if not from a collection |
| `{index}` | 1-based original position in the collection, zero-padded to the digit count of the collection size (`07` of 24); empty if not from a collection |
| `{quality}` | `1080p`-style for mp4 (the selected size), `320k`-style for mp3 |
| `{ext}` | `mp4` or `mp3` |

Syntax (checked in phase 1):

- `{{` and `}}` produce literal `{` and `}`. Any other unmatched brace, or an unknown token, is a usage error.
- `/` and `\` both separate path components, on every OS.
- A template that is absolute, starts with a drive letter (`C:`), or starts with `\\` or `//` is a usage error.
- A component that is exactly `.` or `..` is a usage error. `..` inside a name (`ep..final`) is allowed.
- If the template does not end in `.{ext}`, `.{ext}` is appended.

### 5.3 Rendering a path

Applied per item, in phase 6:

1. Substitute tokens.
2. In every component, replace `/ \ : * ? " < > |` and control characters with `_`; remove leading and trailing spaces and dots.
3. If a component's base name (before the first `.`) is a Windows reserved device name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, any case), prefix it with `_`. This applies on every OS so libraries copy safely to Windows.
4. Remove directory components that are empty. If the file name is empty apart from its extension, the item fails with `invalid_name`.
5. Limit every component to 200 UTF-8 bytes, counting the extension and any collision suffix (§5.4). Shorten the part before the extension at a Unicode scalar boundary and end it with `…`.
6. If the full path exceeds the OS path limit, the item fails with `path_too_long`.

### 5.4 Existing files and collisions

For each item, in queue order:

1. **Library skip** (§7.3) is checked first. A skipped item gets no path.
2. **Reservation.** The rendered path is reserved for this item. A path already reserved by an earlier item in this run, or by a concurrent CLI or desktop run (coordinated through a lock in the data directory), counts as occupied.
3. **Without `--overwrite`:** if the path is occupied or a file or directory exists there, the item uses `<stem> (2).<ext>`, then `(3)`, and so on, taking the smallest free number. The 200-byte limit of §5.3 is recalculated with the suffix.
4. **With `--overwrite`:** an existing **regular file** at the path is replaced atomically, only after the new file is fully processed. A path reserved by another item in this run still gets a suffix as in step 3. An existing directory is never replaced; the item fails with `write_denied`.
5. grab never follows a symbolic link at the destination path or in any directory component it creates. A symlink there fails the item with `write_denied`.
6. An item counts as `done` only after its file is installed at the final path **and** its library entry is recorded. If recording fails, the item fails with `library_error`; the installed file is kept and its path is reported.

## 6. Processing

| Flag | Argument | Default | Rules |
|---|---|---|---|
| `--trim` | `<START>-<END>` | off | Exactly one item (§6.1). |
| `--subs` | none, or `=LIST` | off | mp4 only. Bare `--subs` means `en`. `--subs=en,pt-BR` sets a list (§6.2). |
| `--no-subs` | — | — | Sets the subtitle list to empty, overriding config. |
| `--thumbnail` / `--no-thumbnail` | — | on | §6.3 |
| `--tags` / `--no-tags` | — | on | §6.4 |
| `--normalize` / `--no-normalize` | — | off | mp3 only (§6.5). |

### 6.1 Trim

Grammar:

- A time is an integer number of seconds (`137`), `M:SS` or `MM:SS` (leading minutes `0`–`59`, one or two digits), or `H:MM:SS` (hours any number of digits, minutes exactly two digits `00`–`59`). Seconds after a colon are always two digits `00`–`59`. Any form may end with `.` and 1–3 fractional digits.
- `START-END`, `START-` (to the end) or `-END` (from the start). `-` alone is a usage error.
- When both are given, `START` must be less than `END` (usage error, phase 1).

Item rules (phase 5):

- After `--items` and duplicate removal, the run must have exactly one item, counting items that will be skipped by the library. Otherwise: usage error `--trim needs exactly one item; got <n>`.
- That item must have a known, finite duration, else it fails with `unsupported_media`.
- `END` past the duration is clamped to the duration with a warning. `START` at or after the duration fails the item with `invalid_trim`.

Accuracy:

- **mp3:** decoded audio is cut to exactly `[START, END)`.
- **mp4:** cuts happen at points where the downloaded video can start decoding, whether its video is copied or converted (§4.1 rule 5). `START` moves back to the nearest such point at or before it; `END` moves forward to the nearest such point at or after it, or to the end of the item. There is no fixed limit on how far a cut moves. Audio and subtitles follow the moved bounds. The actual bounds are reported (human output and the `done` event's `trim` field).

### 6.2 Subtitles

- `LIST` is comma-separated language tags of the form `ll` or `ll-RR` (letters only). Tags are compared case-insensitively; duplicates are removed, keeping first-seen order.
- A requested tag matches only a track with exactly that tag (`en` does not match `en-US`).
- For each tag: an uploaded text track is used if present; otherwise an automatic, untranslated text track, with a warning; otherwise a warning and no track for that tag.
- Source format preference: SRT, then WebVTT, then TTML, then any other text format the engine can convert.
- Tracks are embedded in the MP4 as selectable text tracks (`mov_text`), in list order. No separate subtitle files are written.
- A subtitle track that is missing, image-based or fails to convert is left out with a warning. The item still succeeds.

### 6.3 Thumbnails

- The largest-area thumbnail the site offers is converted to JPEG and embedded: MP4 cover image, or MP3 ID3 `APIC` front cover.
- If none exists or it cannot be fetched or converted, a warning is printed and the item still succeeds.

### 6.4 Tags

| Field | MP4 metadata | MP3 ID3v2.4 |
|---|---|---|
| title | `title` | `TIT2` |
| uploader | `artist` | `TPE1` |
| collection title | `album` (collection items only) | `TALB` (collection items only) |
| collection index / size | `track` (collection items only) | `TRCK` as `n/total` (collection items only) |
| upload date | `date` | `TDRC` |
| source URL | `comment` | `COMM` |

A field whose value is unknown is omitted.

### 6.5 Loudness

- Two-pass loudness normalisation to integrated −14 LUFS, true peak −1 dBTP, loudness range 11 LU (EBU R128 measurement).
- Applied after trim, before MP3 encoding.
- Silent input stays silent, with a warning.
- A normalisation failure fails the item with `processing_error`.

## 7. Collections and library

| Flag | Argument | Default | Rules |
|---|---|---|---|
| `--items` | ranges | all items | Applies to every collection in the run. |
| `--skip-existing` / `--no-skip-existing` | — | on | §7.3 |

### 7.1 `--items`

- Comma-separated `N`, `N-M` or `N-`; 1-based; `N` and `M` positive integers with `N ≤ M`. Anything else is a usage error. Example: `1-5,8,12-`.
- Positions are the collection's **original** positions; entries the site lists as unavailable still count. Overlapping ranges are merged; selected items keep collection order. `{index}` keeps the original position.
- Positions beyond the collection's length are ignored. If nothing is selected from a collection, a warning is printed.
- If the run has no collection, a warning is printed and `--items` is ignored.

### 7.2 Collection folders

Collection items use the collection template (§5.2), so by default they are saved in a folder named after the collection.

### 7.3 Library index

- The library index lives in the data directory (§10.1) and is shared with the desktop app.
- An entry records platform, video ID, format and the **output recipe**: quality or bitrate, trim bounds as requested (converted to seconds), subtitle list, and loudness normalisation on/off. Thumbnail and tag settings are not part of the recipe.
- An entry is added when an item is `done` (§5.4 step 6). Removing an item in the desktop Library removes its entry.
- With skipping on, an item is skipped with reason `in_library` when an entry with the same platform, video ID, format and recipe exists, whether or not the file still exists on disk.
- With `--no-skip-existing`, the index is not consulted; finished items still add or update entries.

## 8. Run control and output

| Flag | Argument | Default | Rules |
|---|---|---|---|
| `-j`, `--jobs` | integer 1–8 | `3` | Items downloading at the same time. |
| `--limit-rate` | rate | `0` (unlimited) | §8.1 |
| `--retries` | integer 0–10 | `3` | §8.2 |
| `--dry-run` | — | off | §8.3 |
| `--json` | — | off | §8.5 |
| `--quiet` | — | off | §8.4 |
| `-v`, `--verbose` | — | off | §8.4 |
| `--no-color` | — | — | §8.4 |

### 8.1 Rate limit

- Format: unsigned decimal integer, optionally followed by `K`, `M` or `G` (upper-case; powers of 1024). Unit: bytes per second of media data. Overflow is a usage error.
- `0` means unlimited.
- With rate `R` and `--jobs N`, each of the `N` job slots is limited to `R / N` (rounded down, at least 1 KiB/s). Total media throughput therefore never exceeds `R`. A slot's unused share is not given to other slots.
- Metadata and resolution requests are not counted.

### 8.2 Retries

- `--retries N` allows up to `N` retries after the first attempt, for each network request the engine makes (page and API requests, media requests and media fragments).
- Delay before retry `k` is `2^(k−1)` seconds (1, 2, 4, …), no jitter.
- When retries are exhausted the item fails with the matching code (usually `network`).

### 8.3 Dry run

- Runs phases 1–5, then plans phase 6 without performing it: library skip, stream selection, final paths and collision suffixes.
- **Writes nothing:** no media, no directories, no config, no library entries, no engine caches. If terms are accepted interactively during a dry run, acceptance applies to this run only and is not saved.
- Human output: one line per item with title, duration, selected quality or bitrate, estimated size (or `unknown`), final path, or `skip: <reason>` / `fail: <code>`.
- Planned paths reflect the file system at planning time and are not reserved.
- Exit 1 if any item fails planning; otherwise 0, including when there is nothing to do.

### 8.4 Human output

All human-readable output goes to **stderr**. stdout is used only by `--json`.

**Live mode** is on when stderr is a terminal that supports cursor control. On Windows, grab first turns on escape-code handling (virtual-terminal processing) for stderr's console; a console that refuses it gets line mode. A dumb terminal (`TERM=dumb`) gets line mode too. Line mode writes no cursor-control or colour sequences.

| Output | Live mode | Line mode | `--quiet` |
|---|---|---|---|
| Progress per active item: `<title> · <pct>% · <done>/<total> · <speed> · <eta>`, then `converting → mp3`, `merging`, `trimming` | ✓ | — | — |
| Result per item: `✓ saved <path>`, `↷ skipped (<reason>)` | ✓ | ✓ | — |
| Result per item: `✗ failed: <message>` | ✓ | ✓ | ✓ |
| Dry-run plan lines | ✓ | ✓ | — |
| Warnings | ✓ | ✓ | ✓ |
| Errors | ✓ | ✓ | ✓ |
| Informational notices (e.g. terms reminder) | ✓ | ✓ | — |
| Summary `done <n> · skipped <n> · failed <n> · <size> in <time>` | ✓ | ✓ | ✓ |

- `-v` additionally prints every engine output line, prefixed `[engine]`. `--quiet` with `-v` is a usage error.
- Colour is used only in live mode, and never when `--no-color` is given or `NO_COLOR` is set to a non-empty value.

### 8.5 JSON events (`--json`)

stdout carries newline-delimited JSON (one UTF-8 object per line). Human output still goes to stderr and follows §8.4.

**Common fields** (every event):

| Field | Type | Meaning |
|---|---|---|
| `v` | integer | Event schema version: `1`. |
| `event` | string | Event name. |
| `ts` | string | RFC 3339 UTC time with milliseconds, e.g. `2026-12-06T14:32:05.123Z`. |
| `item` | string or null | Run-local item ID, or `null` for run-wide events. |

**Item IDs** are `"1"`, `"2"`, … assigned in queue order to every item, including `invalid_source` lines, sources that fail to resolve, and items later skipped.

**Per-item event order:** `resolved` (only if resolution succeeded) → `started` → `progress`/`converting` (any number) → exactly **one** terminal event: `done`, `skipped` or `failed`. A skipped item has `resolved` then `skipped`. An item that failed before resolution has only `failed`.

**Events:**

| `event` | Field | Type |
|---|---|---|
| `resolved` | `url` | string |
| | `platform` | string |
| | `id` | string |
| | `title` | string |
| | `uploader` | string or null |
| | `duration_s` | number ≥ 0, or null |
| | `collection` | null, or object `{title: string, index: integer ≥ 1, count: integer ≥ 1}` |
| | `format` | `"mp4"` or `"mp3"` |
| | `quality` | string, `"1080p"` or `"320k"` style |
| | `est_bytes` | integer ≥ 0, or null |
| | `path` | string or null (null when the item will be skipped) |
| `started` | — | — |
| `progress` | `bytes` | integer ≥ 0 — media bytes received for this item so far, all streams together, counting each byte once even across retries |
| | `total_bytes` | integer ≥ 0, or null |
| | `speed_bps` | integer ≥ 0 |
| | `eta_s` | number ≥ 0, or null |
| `converting` | `step` | `"merge"`, `"mp3"`, `"trim"`, `"normalize"`, `"subs"`, `"tags"` |
| | `percent` | number 0–100, or null |
| `done` | `path` | string — final path |
| | `bytes` | integer — final file size |
| | `trim` | null, or `{start_s: number, end_s: number}` actual bounds |
| `skipped` | `reason` | `"in_library"` or `"duplicate"` |
| `failed` | `url` | string or null |
| | `code` | string, from the table below |
| | `message` | string, human text, not stable |
| | `path` | string or null — set only for `library_error` |
| `summary` | `done`, `skipped`, `failed`, `cancelled` | integers ≥ 0; `failed` excludes `cancelled` |
| | `planned` | integer ≥ 0 — dry run only, else 0 |
| | `bytes` | integer ≥ 0 — sum of final file sizes of `done` items |
| | `elapsed_s` | number ≥ 0 |

**Failure codes:**

| Code | Meaning |
|---|---|
| `invalid_source` | link-file or stdin line is not a valid URL |
| `unsupported_url` | no extractor for this URL |
| `unavailable` | removed, live in progress, upcoming, or otherwise not downloadable |
| `private` | private video |
| `login_required` | site requires sign-in |
| `geo_blocked` | not available in this region |
| `drm_protected` | only DRM-protected streams |
| `missing_stream` | required video or audio stream does not exist |
| `unsupported_media` | streams exist but none fits this contract |
| `invalid_trim` | trim bounds invalid for this item |
| `invalid_name` | rendered file name is empty |
| `path_too_long` | rendered path exceeds the OS limit |
| `network` | network failure after retries |
| `disk_full` | no space left |
| `write_denied` | cannot write the destination (permissions, symlink, directory in the way) |
| `processing_error` | conversion, merge, trim or normalisation failed |
| `library_error` | file installed but library entry not recorded |
| `engine_error` | engine failed in a way not covered above |
| `cancelled` | interrupted (§8.6) |

**Dry run** emits `resolved`, `skipped`, `failed` and `summary` only. `summary.planned` counts items that would be downloaded; `done` and `bytes` are 0.

**Before item work:** usage errors (phases 1 and 5), the terms check (phase 2) and engine preflight (phase 3) write no JSON; they print to stderr only.

**Compatibility:** within `v: 1`, new events, new fields and new failure codes may be added; existing names, types and meanings never change. Consumers must ignore unknown events, fields and codes. Any other change increments `v`.

### 8.6 Interruption and resume

- **First Ctrl-C** (SIGINT) or SIGTERM: no new items start; active transfers and processing stop; every unfinished item gets a terminal `failed` event with code `cancelled`; the summary is printed; exit 130.
- **Second Ctrl-C:** exit 130 immediately, without summary.
- Partial data is kept in a work directory inside the data directory (§10.1), not next to the final file.
- On a later run, a partial download is resumed only when platform, video ID, selected stream IDs and output recipe (§7.3) all match; otherwise it is discarded and the transfer restarts with a warning. Transfers the site does not allow resuming restart with a warning. Interrupted processing restarts from the complete downloaded inputs.
- Work-directory data not used by any run for 7 days is deleted at the start of the next run.

## 9. Usage terms

The CLI enforces the same usage terms as the desktop app's disclaimer. Acceptance is stored in the config file as `terms_accepted_version` and shared with the desktop app. The current terms version is `1`.

- **Interactive** means stdin and stderr are both terminals and `-` is not among the sources.
- Terms are **accepted** when `terms_accepted_version` ≥ the current terms version.

| Situation | Behaviour |
|---|---|
| Not accepted, interactive | Print the terms text (below) to stderr, then `Only download content you own or have permission to use. Continue? [y/N] `. `y` or `yes` (any case) accepts and continues. Any other input or end of input: exit 4. |
| Not accepted, not interactive | Exit 4 with `grab: usage terms not accepted. Run grab once in a terminal, or pass --accept-terms.` |
| `--accept-terms` given | Accepts, prints `usage terms accepted (version 1)` to stderr, continues. With no sources, exits 0. |
| Accepted, and config `usage_reminder_every_launch = true` | Prints the notice `reminder: only download content you own or have permission to use.` to stderr. Hidden by `--quiet`. Never prompts. |

- Accepting saves `terms_accepted_version` to the config file atomically, keeping all other keys and comments. If saving fails: usage error `could not save terms acceptance to <path>: <reason>`. Exception: during `--dry-run` acceptance is not saved (§8.3).
- `--doctor`, `--update-engine`, `--help` and `--version` do not need acceptance.

Terms text (version 1):

```
Before you grab — only download what you're allowed to.

  ✓ Your own content, or content you have the owner's permission to save.
  ✓ Openly licensed or public-domain media, used as its licence allows.
  ✗ Not for re-uploading, reselling or redistributing other people's work,
    or getting around paywalls and private videos.
  ✗ Not a way around a platform's terms. Many sites forbid downloading.

You are responsible for how you use grab and the files it saves.
```

## 10. Configuration

### 10.1 Locations

| OS | Config file | Data directory |
|---|---|---|
| macOS | `~/Library/Application Support/grab/config.toml` | `~/Library/Application Support/grab/` |
| Windows | `%APPDATA%\grab\config.toml` | `%LOCALAPPDATA%\grab\` |
| Linux | `$XDG_CONFIG_HOME/grab/config.toml`, else `~/.config/grab/config.toml` | `$XDG_DATA_HOME/grab/`, else `~/.local/share/grab/` |

The data directory holds the library index, the engine bundle (`engine/`), the work directory (`work/`) and the run lock.

- An empty or relative XDG value is ignored.
- `--config <PATH>` uses a different config file for this run. It replaces settings and the terms record only; the data directory is unchanged. Relative `PATH` is resolved against the current directory. A missing file given with `--config` is a usage error. A missing file at the default location means all defaults.
- Paths inside the config may start with `~` or `~/` (home directory). Other `~user` forms and environment variables are not expanded. Relative paths are resolved against the config file's directory.

### 10.2 Precedence

Command-line flag > config file > built-in default. Repeated flags follow §2 rule 6.

### 10.3 Keys

| Key | Type | Default | Flags |
|---|---|---|---|
| `format` | `"mp4"` \| `"mp3"` | `"mp4"` | `-f`, `-x` |
| `quality` | string (§4) | `"1080"` | `-q` |
| `bitrate` | integer (§4) | `320` | `-b` |
| `video_dir` | path | §5.1 | `-o` |
| `audio_dir` | path | §5.1 | `-o` |
| `name` | template | §5.2, not from a collection | `-n` |
| `collection_name` | template | §5.2, from a collection | `-n` |
| `thumbnail` | boolean | `true` | `--thumbnail`, `--no-thumbnail` |
| `tags` | boolean | `true` | `--tags`, `--no-tags` |
| `normalize` | boolean | `false` | `--normalize`, `--no-normalize` |
| `subs` | array of strings | `[]` | `--subs`, `--subs=LIST`, `--no-subs` |
| `skip_existing` | boolean | `true` | `--skip-existing`, `--no-skip-existing` |
| `overwrite` | boolean | `false` | `--overwrite`, `--no-overwrite` |
| `jobs` | integer | `3` | `-j` |
| `limit_rate` | string | `"0"` | `--limit-rate` |
| `retries` | integer | `3` | `--retries` |
| `terms_accepted_version` | integer | `0` | `--accept-terms` |
| `usage_reminder_every_launch` | boolean | `false` | none (desktop Settings) |

- Every value is validated by the same rules as its flag, even when the current run would not use it. An invalid value is a usage error naming the key.
- Format-specific keys (`quality`, `bitrate`, `subs`, `normalize`) are ignored when they do not apply to the effective format. That is not an error.
- Unknown keys print a warning and are ignored, so an older CLI can read a config written by a newer desktop app.
- The CLI writes the config file only to record terms acceptance (§9).

## 11. Meta flags

### 11.1 Flags

| Flag | Behaviour | Exit |
|---|---|---|
| `-h`, `--help` | Usage, flags grouped as §4–§8. | 0 |
| `-V`, `--version` | `grab <version> · yt-dlp <version> · ffmpeg <version> · deno <version>`; a missing part shows `not found`. | 0 |
| `--doctor` | Runs every check below and reports each one. | see below |
| `--update-engine` | §11.3 | 0 or 3 |
| `--accept-terms` | §9. May be combined with sources and other options. | 0 when given alone |

`--doctor` and `--update-engine` cannot be combined with sources or with options from §4–§8 (usage error `<flag> cannot be used with sources or download options`).

`--doctor` checks: each engine part (§1.2) is found and reports a supported version; ffmpeg provides the MP3 encoder, AAC encoder, H.264 encoder (`libx264`), `loudnorm` filter, `mov_text` subtitle encoder and MP4 muxer; config parses and validates; both download directories exist or can be created and are writable; terms status. Exit: 2 if the config is invalid; otherwise 3 if any engine check fails; otherwise 0 (warnings allowed).

### 11.2 Engine lookup and preflight

- For each engine part: the binary in the data directory's `engine/` folder is used if present, otherwise the one on `PATH`. yt-dlp is looked for in `engine/yt-dlp-folder/` first (the executable named as in the zip, such as `yt-dlp_linux` or `yt-dlp.exe`), then as the single file `engine/yt-dlp` (`yt-dlp.exe` on Windows).
- A part's reported version is remembered for as long as its file keeps the same size and modification time, so repeated checks in one process do not run it again.
- Preflight (phase 3) checks that every part needed by the effective options is found, runs, and has the capabilities listed under `--doctor` that those options need. Failure: exit 3 with `grab: <part> <problem>. Run grab --doctor.`
- After preflight passes, any engine failure while working on an item is an item failure (exit 1), not exit 3.

### 11.3 `--update-engine`

- Updates **yt-dlp only**. ffmpeg, ffprobe and Deno are updated with grab releases.
- Picks the newest stable (non-prerelease) release from the official yt-dlp GitHub repository and its folder-build zip for this OS and CPU architecture (on Linux, the zip for the C library grab runs with): `yt-dlp_macos.zip`, `yt-dlp_win.zip`, `yt-dlp_win_x86.zip`, `yt-dlp_win_arm64.zip`, `yt-dlp_linux.zip`, `yt-dlp_linux_aarch64.zip`, `yt-dlp_musllinux.zip` or `yt-dlp_musllinux_aarch64.zip`.
- Downloads the asset, the release's `SHA2-256SUMS` and its signature `SHA2-256SUMS.sig` from that same release. Verifies the signature with the yt-dlp public key shipped inside grab, then the asset's hash against the verified sums. A missing or invalid signature or hash fails the update.
- "Already latest" means the SHA-256 of the zip the installed folder came from, kept in `engine/yt-dlp-folder/.source-sha256`, equals the hash listed in the newest release's verified sums.
- Only one update runs at a time (data-directory lock). The zip is unpacked next to the old folder; an entry whose path leads outside the folder fails the update. The new folder replaces the old one only after its executable runs and reports the expected version, by two renames; if the second fails, the old folder is put back. Once it is in place, a single-file `engine/yt-dlp` (`yt-dlp.exe` on Windows) is removed; on Windows a file that is running stays until a later update.
- Exit 0 on success or already latest. Exit 3 on any failure; the previous binary is kept.
- grab never updates the engine except through this flag.

## 12. Exit codes

| Code | Meaning | Set in |
|---|---|---|
| 0 | Every item done or skipped (or, in dry run, planned or skipped). Includes runs with nothing to do. | phase 6 |
| 1 | At least one item failed with a code other than `cancelled`. Others may have succeeded. | phase 6 |
| 2 | Usage error. No media was downloaded. | phases 1, 5 |
| 3 | Engine missing, broken or lacking a needed capability. | phase 3, `--doctor`, `--update-engine` |
| 4 | Usage terms not accepted. | phase 2 |
| 130 | Interrupted. Always 130 once phase 6 has started, even if items had already failed. | §8.6 |

The run phases (§3.5) decide which code applies; a run ends at the first phase that fails.

## 13. Flag combination rules

Usage errors detected in phase 1. They apply only to options given **on the command line**, checked against the effective format after §10.2:

| Combination | Message |
|---|---|
| `--quality` with format mp3 | `--quality applies to mp4; use --bitrate for mp3` |
| `--subs` or `--subs=LIST` with format mp3 | `--subs applies to mp4 only` |
| `--bitrate` with format mp4 | `--bitrate applies to mp3; use --quality for mp4` |
| `--normalize` with format mp4 | `--normalize applies to mp3 only` |
| `--quiet` with `--verbose` | `--quiet and --verbose cannot be used together` |
| `--doctor` or `--update-engine` with sources or §4–§8 options | `<flag> cannot be used with sources or download options` |
| more than one of `--doctor`, `--update-engine`, `--help`, `--version` | `choose one of --doctor, --update-engine, --help, --version` |

Negative switches (`--no-normalize`, `--no-subs`) are never combination errors.

`--trim` with more than one item is checked in phase 5 (§6.1).

## 14. Stability

- The CLI contract follows grab's semantic version.
- Within a major version, flags, short flags, config keys, defaults, exit codes, failure codes and JSON `v: 1` fields are never removed, renamed or given a different meaning. New flags, keys, events, fields and failure codes may be added.
- Reserved short flags: `-f -x -q -b -o -n -j -v -h -V`.

## 15. Out of scope for version 1

These may be added later as new flags under §14:

- Signing in or browser cookies for private or members-only videos.
- Proxy settings.
- Output formats other than MP4 and MP3, and custom engine format strings.
- Shell completion scripts.
- Environment variables other than `NO_COLOR` and the OS and XDG directory variables in §5.1 and §10.1.

## 16. Examples

```sh
# One video, defaults: 1080p MP4 into ~/Movies/grab/YouTube/
grab https://www.youtube.com/watch?v=aQ7f-k2Lw0c

# Three links at once, as 192 kbps MP3 into Downloads
grab -x -b 192 -o ~/Downloads/grab https://a.example/1,https://b.example/2 https://c.example/3

# A file of links, 5 at a time, at most 4 MiB/s in total
grab links.txt -j 5 --limit-rate 4M

# First five tracks of a playlist as MP3, flat names in one folder
grab -x --items 1-5 -n '{index} {title}' 'https://www.youtube.com/playlist?list=PLx9'

# Part of a video, with English and Brazilian Portuguese subtitles
grab --trim 2:17-8:24 --subs=en,pt-BR https://vimeo.com/123456

# Everything up to 8:24
grab --trim -8:24 https://vimeo.com/123456

# Show the plan only
grab --dry-run links.txt

# Scripting: print the path of each saved file
grab --json --accept-terms links.txt | jq -r 'select(.event=="done") | .path'
```

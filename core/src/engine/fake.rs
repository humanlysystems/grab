//! Shell-script stand-ins for the engine parts, for tests on unix. Each
//! script prints a version line and, for ffmpeg, capability listings.
//!
//! Beyond version checks the scripts do just enough to drive a run: yt-dlp
//! prints `fake-info/<last URL segment>.json` for `-J` (or fails like a
//! private video when there is none) and writes one small file per
//! requested stream; ffmpeg writes its output file; ffprobe names the video
//! codec as H.264 and lists one key frame.

use std::fs;
use std::io;
use std::path::Path;

use super::EnginePart;
use super::caps::{Capability, Listing};

/// What the fake engine reports. `None` in `versions` leaves that part out.
#[derive(Debug, Clone)]
pub struct FakeEngine<'a> {
    /// First output line per part, in [`EnginePart::ALL`] order.
    pub versions: [Option<&'a str>; 4],
    /// ffmpeg capabilities the listings leave out.
    pub lacking: &'a [Capability],
    /// A part that fails every run with an error line.
    pub failing: Option<EnginePart>,
    /// `(last URL segment, yt-dlp -J output)` pairs the fake yt-dlp serves.
    pub sites: &'a [(&'a str, &'a str)],
}

impl FakeEngine<'_> {
    /// Supported versions of every part with every capability.
    pub fn good() -> Self {
        Self {
            versions: [
                Some("2026.12.06"),
                Some("ffmpeg version 7.1 Copyright (c) 2000-2024"),
                Some("ffprobe version 7.1 Copyright (c) 2007-2024"),
                Some("deno 2.3.1 (stable, release, aarch64-apple-darwin)"),
            ],
            lacking: &[],
            failing: None,
            sites: &[],
        }
    }

    /// Writes one executable script per present part into `directory`.
    pub fn install(&self, directory: &Path) -> io::Result<()> {
        fs::create_dir_all(directory)?;
        for (part, version) in EnginePart::ALL.into_iter().zip(self.versions) {
            let Some(version) = version else { continue };
            let script = if self.failing == Some(part) {
                "#!/bin/sh\necho \"error: cannot load library\" >&2\nexit 1\n".to_owned()
            } else if part == EnginePart::Ffmpeg {
                self.ffmpeg_script(version)
            } else if part == EnginePart::YtDlp {
                yt_dlp_script(version)
            } else if part == EnginePart::Ffprobe {
                ffprobe_script(version)
            } else {
                format!("#!/bin/sh\necho '{version}'\n")
            };
            write_executable(&directory.join(part.file_name()), &script)?;
        }
        Ok(())
    }

    fn ffmpeg_script(&self, version: &str) -> String {
        let mut script = String::from("#!/bin/sh\ncase \"$*\" in\n");
        for listing in Listing::ALL {
            script.push_str(&format!(
                "  *{}*) echo 'Header:'; echo ' ------'\n",
                listing.flag()
            ));
            for capability in Capability::ALL {
                if capability.listing() == listing && !self.lacking.contains(&capability) {
                    script.push_str(&format!(
                        "    echo ' A..... {} entry'\n",
                        capability.ffmpeg_name()
                    ));
                }
            }
            script.push_str("    ;;\n");
        }
        script.push_str(&format!("  *-version*) echo '{version}' ;;\n"));
        script.push_str(FFMPEG_OUTPUT);
        script.push_str("esac\n");
        script
    }

    /// Writes the engine scripts and the yt-dlp fixtures.
    pub fn install_with_sites(&self, directory: &Path) -> io::Result<()> {
        self.install(directory)?;
        let sites = directory.join("fake-info");
        fs::create_dir_all(&sites)?;
        for (name, json) in self.sites {
            fs::write(sites.join(format!("{name}.json")), json)?;
        }
        Ok(())
    }
}

/// The last argument is the output; `-` (a measuring pass) writes nothing
/// but prints a loudness measurement like loudnorm does.
const FFMPEG_OUTPUT: &str = r#"  *) for last; do :; done
     case "$*" in *print_format=json*)
       printf '{\n"input_i" : "-20.00",\n"input_tp" : "-3.00",\n"input_lra" : "5.00",\n"input_thresh" : "-30.00",\n"target_offset" : "0.10"\n}\n' >&2 ;;
     esac
     [ "$last" = "-" ] || printf 'media' > "$last" ;;
"#;

fn ffprobe_script(version: &str) -> String {
    format!(
        "#!/bin/sh\ncase \"$*\" in\n  *-version*) echo '{version}' ;;\n  *codec_name*) echo 'h264' ;;\n  *) echo '0.000000,K__' ;;\nesac\n"
    )
}

fn yt_dlp_script(version: &str) -> String {
    // Builtins only: the tests run with an empty PATH.
    format!(
        r#"#!/bin/sh
case "$*" in *--version*) echo '{version}'; exit 0 ;; esac
here=${{0%/*}}
json=0; files=""; template=""; formats=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in
    -J) json=1 ;;
    -f) shift; formats="$1" ;;
    -o) shift; case "$1" in subtitle:*) ;; *) template="$1" ;; esac ;;
    --print-to-file) shift; shift; files="$1" ;;
    --) shift; url="$1" ;;
  esac
  shift
done
name=${{url##*/}}
if [ $json = 1 ]; then
  if [ -f "$here/fake-info/$name.json" ]; then
    while IFS= read -r line || [ -n "$line" ]; do printf '%s\n' "$line"; done < "$here/fake-info/$name.json"
    exit 0
  fi
  echo "ERROR: [fake] $name: Private video. Sign in if you've been granted access" >&2
  exit 1
fi
work=${{template%/*}}
IFS=,
for id in $formats; do
  path="$work/$id.bin"
  printf 'stream' > "$path"
  echo "GRABPROGRESS $id 6 6 NA 3"
  printf '%s\t%s\n' "$id" "$path" >> "$files"
done
"#
    )
}

fn write_executable(path: &Path, script: &str) -> io::Result<()> {
    fs::write(path, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

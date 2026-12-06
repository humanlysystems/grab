//! Shell-script stand-ins for the engine parts, for tests on unix. Each
//! script prints a version line and, for ffmpeg, capability listings.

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
        script.push_str(&format!("  *) echo '{version}' ;;\nesac\n"));
        script
    }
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

//! Human output on stderr in line mode (spec §8.4): results, warnings,
//! dry-run plan lines and the summary, one line each.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Mutex;

use grabbr::events::{Event, EventSink, ItemId, ResolvedEvent, SkipReason, Summary};

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub quiet: bool,
    pub verbose: bool,
    pub dry_run: bool,
}

pub struct LineRenderer<'a> {
    stderr: Mutex<&'a mut (dyn Write + Send)>,
    options: RenderOptions,
    /// Titles by item, so later lines can name their item.
    titles: Mutex<HashMap<ItemId, String>>,
}

impl<'a> LineRenderer<'a> {
    pub fn new(stderr: &'a mut (dyn Write + Send), options: RenderOptions) -> Self {
        Self {
            stderr: Mutex::new(stderr),
            options,
            titles: Mutex::new(HashMap::new()),
        }
    }

    pub fn warning(&self, message: &str) {
        self.line(&format!("warning: {message}"));
    }

    fn line(&self, text: &str) {
        let mut stderr = self
            .stderr
            .lock()
            .expect("no writer panics while holding the lock");
        // A closed stderr must not stop the run.
        let _ = writeln!(stderr, "{text}");
    }

    fn title(&self, item: ItemId) -> Option<String> {
        self.titles
            .lock()
            .expect("no writer panics while holding the lock")
            .get(&item)
            .cloned()
    }

    fn resolved(&self, event: &ResolvedEvent<'_>) {
        // copy: one title per item, kept for its result line
        self.titles
            .lock()
            .expect("no writer panics while holding the lock")
            .insert(event.item, event.title.to_owned());
        if self.options.dry_run && !self.options.quiet {
            if let Some(path) = event.path {
                self.line(&plan_line(event, &path.display().to_string()));
            }
        }
    }
}

impl EventSink for LineRenderer<'_> {
    fn emit(&self, event: &Event<'_>) {
        let quiet = self.options.quiet;
        match event {
            Event::Resolved(resolved) => self.resolved(resolved),
            Event::Done { path, trim, .. } if !quiet => {
                let trimmed = trim.map_or_else(String::new, |trim| {
                    format!(
                        " (trimmed to {}–{})",
                        clock(trim.start_s),
                        clock(trim.end_s)
                    )
                });
                self.line(&format!("✓ saved {}{trimmed}", path.display()));
            }
            Event::Skipped { item, reason } if !quiet => {
                let name = self.title(*item).unwrap_or_default();
                let reason = match reason {
                    SkipReason::InLibrary => "in library",
                    SkipReason::Duplicate => "duplicate",
                };
                if self.options.dry_run {
                    self.line(&format!("{name} · skip: {reason}"));
                } else {
                    self.line(&format!("↷ skipped ({reason}) {name}"));
                }
            }
            Event::Failed {
                item, url, failure, ..
            } => {
                let name = item
                    .and_then(|item| self.title(item))
                    .or_else(|| url.map(str::to_owned));
                let message = match name {
                    Some(name) => format!("{name}: {failure}"),
                    None => failure.to_string(),
                };
                if self.options.dry_run && !quiet {
                    self.line(&format!("fail: {} · {message}", failure.code));
                } else {
                    self.line(&format!("✗ failed: {message}"));
                }
            }
            Event::Warning { item, message } => match item.and_then(|item| self.title(item)) {
                Some(name) => self.warning(&format!("{name}: {message}")),
                None => self.warning(message),
            },
            Event::EngineLine { line, .. } if self.options.verbose => {
                self.line(&format!("[engine] {line}"));
            }
            Event::Summary(summary) => self.line(&summary_line(summary, self.options.dry_run)),
            _ => {}
        }
    }
}

/// `<title> · <platform> · <duration> · <quality> · <size> → <path>`
fn plan_line(event: &ResolvedEvent<'_>, path: &str) -> String {
    let duration = event.duration_s.map_or_else(|| "unknown".to_owned(), clock);
    let size = event.est_bytes.map_or_else(|| "unknown".to_owned(), size);
    format!(
        "{} · {} · {duration} · {} · {size} → {path}",
        event.title, event.platform, event.quality
    )
}

fn summary_line(summary: &Summary, dry_run: bool) -> String {
    let mut line = format!(
        "done {} · skipped {} · failed {}",
        summary.done,
        summary.skipped,
        summary.failed + summary.cancelled
    );
    if dry_run {
        line.push_str(&format!(" · planned {}", summary.planned));
    }
    line.push_str(&format!(
        " · {} in {}",
        size(summary.bytes),
        elapsed(summary.elapsed_s)
    ));
    line
}

/// `M:SS` or `H:MM:SS`.
pub fn clock(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Binary units, one decimal: `12.3 MiB`.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// `4s`, `1m 05s`, `1h 02m`.
pub fn elapsed(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    match (total / 3600, total / 60 % 60, total % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, seconds) => format!("{minutes}m {seconds:02}s"),
        (hours, minutes, _) => format!("{hours}h {minutes:02}m"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use grabbr::events::CollectionRef;
    use grabbr::format::Format;
    use grabbr::media::{FailureCode, ItemFailure};

    use super::*;

    fn render(options: RenderOptions, events: &[Event<'_>]) -> String {
        let mut output: Vec<u8> = Vec::new();
        {
            let renderer = LineRenderer::new(&mut output, options);
            events.iter().for_each(|event| renderer.emit(event));
        }
        String::from_utf8(output).unwrap()
    }

    const NORMAL: RenderOptions = RenderOptions {
        quiet: false,
        verbose: false,
        dry_run: false,
    };

    fn resolved<'a>(path: Option<&'a Path>) -> Event<'a> {
        Event::Resolved(ResolvedEvent {
            item: 1,
            url: "https://v.example/1",
            platform: "YouTube",
            id: "1",
            title: "Morning light",
            uploader: None,
            duration_s: Some(212.4),
            collection: Some(CollectionRef {
                title: "Sets",
                index: 1,
                count: 2,
            }),
            format: Format::Mp4,
            quality: "1080p",
            est_bytes: Some(5 * 1024 * 1024),
            path,
        })
    }

    #[test]
    fn line_mode_results_warnings_and_summary() {
        let failure = ItemFailure::new(FailureCode::Private, "This video is private");
        let summary = Summary {
            done: 1,
            failed: 1,
            bytes: 1536,
            elapsed_s: 65.0,
            ..Summary::default()
        };
        let output = render(
            NORMAL,
            &[
                resolved(Some(Path::new("/m/a.mp4"))),
                Event::Warning {
                    item: Some(1),
                    message: "no cover image",
                },
                Event::Done {
                    item: 1,
                    path: Path::new("/m/a.mp4"),
                    bytes: 1536,
                    trim: None,
                },
                Event::Failed {
                    item: Some(2),
                    url: Some("https://v.example/2"),
                    failure: &failure,
                    path: None,
                },
                Event::EngineLine {
                    item: Some(1),
                    line: "hidden without -v",
                },
                Event::Summary(summary),
            ],
        );
        assert_eq!(
            output,
            "warning: Morning light: no cover image\n\
             ✓ saved /m/a.mp4\n\
             ✗ failed: https://v.example/2: This video is private\n\
             done 1 · skipped 0 · failed 1 · 1.5 KiB in 1m 05s\n"
        );
    }

    #[test]
    fn quiet_keeps_failures_warnings_and_summary() {
        let failure = ItemFailure::new(FailureCode::Network, "timed out");
        let quiet = RenderOptions {
            quiet: true,
            ..NORMAL
        };
        let output = render(
            quiet,
            &[
                resolved(Some(Path::new("/m/a.mp4"))),
                Event::Done {
                    item: 1,
                    path: Path::new("/m/a.mp4"),
                    bytes: 1,
                    trim: None,
                },
                Event::Skipped {
                    item: 1,
                    reason: SkipReason::Duplicate,
                },
                Event::Failed {
                    item: Some(1),
                    url: None,
                    failure: &failure,
                    path: None,
                },
                Event::Summary(Summary::default()),
            ],
        );
        assert_eq!(
            output,
            "✗ failed: Morning light: timed out\ndone 0 · skipped 0 · failed 0 · 0 B in 0s\n"
        );
    }

    #[test]
    fn dry_run_prints_plan_lines() {
        let dry = RenderOptions {
            dry_run: true,
            ..NORMAL
        };
        let output = render(dry, &[resolved(Some(Path::new("/m/a.mp4")))]);
        assert_eq!(
            output,
            "Morning light · YouTube · 3:32 · 1080p · 5.0 MiB → /m/a.mp4\n"
        );
    }

    #[test]
    fn verbose_shows_engine_lines() {
        let verbose = RenderOptions {
            verbose: true,
            ..NORMAL
        };
        let output = render(
            verbose,
            &[Event::EngineLine {
                item: None,
                line: "[youtube] x",
            }],
        );
        assert_eq!(output, "[engine] [youtube] x\n");
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(clock(3725.0), "1:02:05");
        assert_eq!(size(3 * 1024 * 1024 * 1024), "3.0 GiB");
        assert_eq!(elapsed(7300.0), "2h 01m");
    }
}

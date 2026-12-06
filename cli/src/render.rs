//! Human output on stderr (spec §8.4). Line mode writes results, warnings,
//! dry-run plan lines and the summary, one line each. Live mode adds one
//! status line per active item below them, redrawn in place.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Mutex;

use grabbr::events::{ConvertStep, Event, EventSink, ItemId, ResolvedEvent, SkipReason, Summary};
use grabbr::extract::TransferProgress;

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub quiet: bool,
    pub verbose: bool,
    pub dry_run: bool,
    /// `None` is line mode.
    pub live: Option<LiveOptions>,
}

#[derive(Debug, Clone, Copy)]
pub struct LiveOptions {
    pub color: bool,
    /// Terminal width in columns, read before every redraw so a resized
    /// window is followed.
    pub width: fn() -> Option<usize>,
}

const FALLBACK_WIDTH: usize = 80;

const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";
const YELLOW: &str = "\x1b[33m";
const DIM: &str = "\x1b[2m";
const RESET: &str = "\x1b[0m";

/// The writer and the status lines currently drawn below the results.
struct Screen<'a> {
    stderr: &'a mut (dyn Write + Send),
    active: Vec<(ItemId, String)>,
    /// Status lines on screen now, erased before anything else is written.
    drawn: usize,
}

impl Screen<'_> {
    fn erase(&mut self) {
        if self.drawn > 0 {
            // Back to the first status line, then clear to the end of the screen.
            let _ = write!(self.stderr, "\x1b[{}F\x1b[J", self.drawn);
            self.drawn = 0;
        }
    }

    fn redraw(&mut self, live: &LiveOptions) {
        // One column is left free: writing the last column makes some
        // terminals wrap, which would break the cursor-up count.
        let columns = (live.width)()
            .unwrap_or(FALLBACK_WIDTH)
            .saturating_sub(1)
            .max(1);
        for (_, status) in &self.active {
            let _ = writeln!(self.stderr, "{}", truncate(status, columns));
        }
        self.drawn = self.active.len();
        let _ = self.stderr.flush();
    }
}

pub struct LineRenderer<'a> {
    screen: Mutex<Screen<'a>>,
    options: RenderOptions,
    /// Titles by item, so later lines can name their item.
    titles: Mutex<HashMap<ItemId, String>>,
}

impl<'a> LineRenderer<'a> {
    pub fn new(stderr: &'a mut (dyn Write + Send), options: RenderOptions) -> Self {
        Self {
            screen: Mutex::new(Screen {
                stderr,
                active: Vec::new(),
                drawn: 0,
            }),
            options,
            titles: Mutex::new(HashMap::new()),
        }
    }

    pub fn warning(&self, message: &str) {
        self.line(&format!("{} {message}", self.paint(YELLOW, "warning:")));
    }

    fn line(&self, text: &str) {
        self.finish(None, text);
    }

    /// Writes a permanent line; in live mode the item's status line goes
    /// away and the remaining ones are drawn again below it.
    fn finish(&self, item: Option<ItemId>, text: &str) {
        let mut screen = self.lock_screen();
        screen.erase();
        if let Some(item) = item {
            screen.active.retain(|(active, _)| *active != item);
        }
        // A closed stderr must not stop the run.
        let _ = writeln!(screen.stderr, "{text}");
        match &self.options.live {
            Some(live) => screen.redraw(live),
            None => {
                let _ = screen.stderr.flush();
            }
        }
    }

    /// Live mode only: replaces the item's status line.
    fn status(&self, item: ItemId, text: impl FnOnce(&str) -> String) {
        let Some(live) = &self.options.live else {
            return;
        };
        if self.options.quiet {
            return;
        }
        let status = text(&self.title(item).unwrap_or_default());
        let mut screen = self.lock_screen();
        screen.erase();
        match screen.active.iter_mut().find(|(active, _)| *active == item) {
            Some((_, current)) => *current = status,
            None => screen.active.push((item, status)),
        }
        screen.redraw(live);
    }

    fn lock_screen(&self) -> std::sync::MutexGuard<'_, Screen<'a>> {
        self.screen
            .lock()
            .expect("no writer panics while holding the lock")
    }

    /// Colour only in live mode and only when allowed (spec §8.4).
    fn paint(&self, colour: &str, text: &str) -> String {
        match self.options.live {
            Some(live) if live.color => format!("{colour}{text}{RESET}"),
            _ => text.to_owned(),
        }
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
        if self.options.dry_run
            && !self.options.quiet
            && let Some(path) = event.path
        {
            self.line(&plan_line(event, &path.display().to_string()));
        }
    }
}

impl EventSink for LineRenderer<'_> {
    fn emit(&self, event: &Event<'_>) {
        let quiet = self.options.quiet;
        match event {
            Event::Resolved(resolved) => self.resolved(resolved),
            Event::Started { item } => self.status(*item, |title| format!("{title} · starting")),
            Event::Progress { item, progress } => {
                self.status(*item, |title| progress_status(title, progress));
            }
            Event::Converting { item, step, .. } => {
                self.status(*item, |title| format!("{title} · {}", step_text(*step)));
            }
            Event::Done {
                item, path, trim, ..
            } if !quiet => {
                let trimmed = trim.map_or_else(String::new, |trim| {
                    format!(
                        " (trimmed to {}–{})",
                        clock(trim.start_s),
                        clock(trim.end_s)
                    )
                });
                let text = format!(
                    "{} saved {}{trimmed}",
                    self.paint(GREEN, "✓"),
                    path.display()
                );
                self.finish(Some(*item), &text);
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
                    let mark = self.paint(DIM, "↷");
                    self.finish(Some(*item), &format!("{mark} skipped ({reason}) {name}"));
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
                    let mark = self.paint(RED, "✗ failed:");
                    self.finish(*item, &format!("{mark} {message}"));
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

/// `<title> · <pct>% · <done>/<total> · <speed> · <eta>`; parts that are
/// not known yet are left out.
fn progress_status(title: &str, progress: &TransferProgress) -> String {
    let mut status = title.to_owned();
    match progress.total_bytes.filter(|total| *total > 0) {
        Some(total) => {
            let percent = (progress.bytes.saturating_mul(100) / total).min(100);
            status.push_str(&format!(
                " · {percent}% · {}/{}",
                size(progress.bytes),
                size(total)
            ));
        }
        None => status.push_str(&format!(" · {}", size(progress.bytes))),
    }
    status.push_str(&format!(" · {}/s", size(progress.speed_bps)));
    if let Some(eta) = progress.eta_s {
        status.push_str(&format!(" · {}", clock(eta)));
    }
    status
}

fn step_text(step: ConvertStep) -> &'static str {
    match step {
        ConvertStep::Merge => "merging",
        ConvertStep::Mp3 => "converting → mp3",
        ConvertStep::Trim => "trimming",
        ConvertStep::Normalize => "normalizing",
        ConvertStep::Subs => "adding subtitles",
        ConvertStep::Tags => "tagging",
    }
}

/// Cuts `text` to `columns` characters, ending in `…` when cut.
fn truncate(text: &str, columns: usize) -> std::borrow::Cow<'_, str> {
    match text.char_indices().nth(columns) {
        None => text.into(),
        Some(_) => {
            let keep = text
                .char_indices()
                .nth(columns - 1)
                .map_or(text.len(), |(index, _)| index);
            format!("{}…", &text[..keep]).into()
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
        live: None,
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

    fn twenty_columns() -> Option<usize> {
        Some(20)
    }

    #[test]
    fn live_mode_redraws_status_lines_below_results() {
        let live = RenderOptions {
            live: Some(LiveOptions {
                color: false,
                width: twenty_columns,
            }),
            ..NORMAL
        };
        let progress = TransferProgress {
            bytes: 512,
            total_bytes: Some(1024),
            speed_bps: 2048,
            eta_s: Some(1.0),
        };
        let output = render(
            live,
            &[
                resolved(Some(Path::new("/m/a.mp4"))),
                Event::Started { item: 1 },
                Event::Progress { item: 1, progress },
                Event::Done {
                    item: 1,
                    path: Path::new("/m/a.mp4"),
                    bytes: 1,
                    trim: None,
                },
            ],
        );
        assert_eq!(
            output,
            "Morning light · st…\n\
             \x1b[1F\x1b[JMorning light · 50…\n\
             \x1b[1F\x1b[J✓ saved /m/a.mp4\n"
        );
    }

    #[test]
    fn colour_only_when_allowed() {
        let coloured = RenderOptions {
            live: Some(LiveOptions {
                color: true,
                width: twenty_columns,
            }),
            ..NORMAL
        };
        let output = render(
            coloured,
            &[Event::Warning {
                item: None,
                message: "x",
            }],
        );
        assert_eq!(output, "\x1b[33mwarning:\x1b[0m x\n");
        let plain = render(
            NORMAL,
            &[Event::Warning {
                item: None,
                message: "x",
            }],
        );
        assert_eq!(plain, "warning: x\n");
    }

    #[test]
    fn truncation_keeps_short_text_and_marks_cuts() {
        assert_eq!(truncate("abc", 3), "abc");
        assert_eq!(truncate("abcd", 3), "ab…");
        assert_eq!(truncate("äöüß", 2), "ä…");
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(clock(3725.0), "1:02:05");
        assert_eq!(size(3 * 1024 * 1024 * 1024), "3.0 GiB");
        assert_eq!(elapsed(7300.0), "2h 01m");
    }
}

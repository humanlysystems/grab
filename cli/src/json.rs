//! `--json` (spec §8.5): one event per line on stdout, next to the human
//! output on stderr.

use std::io::Write;
use std::sync::Mutex;
use std::time::SystemTime;

use grabbr::events::{Event, EventSink};
use grabbr::events_json::json_line;

pub struct JsonLines<'a> {
    stdout: Mutex<&'a mut (dyn Write + Send)>,
}

impl<'a> JsonLines<'a> {
    pub fn new(stdout: &'a mut (dyn Write + Send)) -> Self {
        Self {
            stdout: Mutex::new(stdout),
        }
    }
}

impl EventSink for JsonLines<'_> {
    fn emit(&self, event: &Event<'_>) {
        let Some(line) = json_line(event, SystemTime::now()) else {
            return;
        };
        let mut stdout = self
            .stdout
            .lock()
            .expect("no writer panics while holding the lock");
        // Flushed per line so a reader of the pipe sees each event as it
        // happens. A closed stdout (reader gone) must not stop the run.
        let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
    }
}

/// Sends every event to both sinks, human output first.
pub struct Both<'s>(pub &'s dyn EventSink, pub &'s dyn EventSink);

impl EventSink for Both<'_> {
    fn emit(&self, event: &Event<'_>) {
        self.0.emit(event);
        self.1.emit(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_json_events_and_skips_human_only_ones() {
        let mut output: Vec<u8> = Vec::new();
        {
            let sink = JsonLines::new(&mut output);
            sink.emit(&Event::Started { item: 4 });
            sink.emit(&Event::Warning {
                item: None,
                message: "human only",
            });
        }
        let text = String::from_utf8(output).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains(r#""event":"started""#));
        assert!(text.contains(r#""item":"4""#));
    }
}

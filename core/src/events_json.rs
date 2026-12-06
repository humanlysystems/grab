//! Events as newline-delimited JSON (spec §8.5, schema version 1).

use std::path::Path;
use std::time::SystemTime;

use serde_json::{Map, Value, json};

use crate::datalock::rfc3339_millis;
use crate::events::{Event, ItemId};

pub const SCHEMA_VERSION: u32 = 1;

/// One JSON line for `event`, or `None` for events that are human output
/// only (warnings, engine lines).
pub fn json_line(event: &Event<'_>, now: SystemTime) -> Option<String> {
    let (name, item, fields) = match event {
        Event::Resolved(resolved) => (
            "resolved",
            Some(resolved.item),
            json!({
                "url": resolved.url,
                "platform": resolved.platform,
                "id": resolved.id,
                "title": resolved.title,
                "uploader": resolved.uploader,
                "duration_s": resolved.duration_s,
                "collection": resolved.collection.map(|place| json!({
                    "title": place.title,
                    "index": place.index,
                    "count": place.count,
                })),
                "format": resolved.format.extension(),
                "quality": resolved.quality,
                "est_bytes": resolved.est_bytes,
                "path": resolved.path.map(path_text),
            }),
        ),
        Event::Started { item } => ("started", Some(*item), json!({})),
        Event::Progress { item, progress } => (
            "progress",
            Some(*item),
            json!({
                "bytes": progress.bytes,
                "total_bytes": progress.total_bytes,
                "speed_bps": progress.speed_bps,
                "eta_s": progress.eta_s,
            }),
        ),
        Event::Converting {
            item,
            step,
            percent,
        } => (
            "converting",
            Some(*item),
            json!({ "step": step.as_str(), "percent": percent }),
        ),
        Event::Done {
            item,
            path,
            bytes,
            trim,
        } => (
            "done",
            Some(*item),
            json!({
                "path": path_text(path),
                "bytes": bytes,
                "trim": trim.map(|trim| json!({ "start_s": trim.start_s, "end_s": trim.end_s })),
            }),
        ),
        Event::Skipped { item, reason } => {
            ("skipped", Some(*item), json!({ "reason": reason.as_str() }))
        }
        Event::Failed {
            item,
            url,
            failure,
            path,
        } => (
            "failed",
            *item,
            json!({
                "url": url,
                "code": failure.code.as_str(),
                "message": failure.message,
                "path": path.map(path_text),
            }),
        ),
        Event::Summary(summary) => (
            "summary",
            None,
            json!({
                "done": summary.done,
                "skipped": summary.skipped,
                "failed": summary.failed,
                "cancelled": summary.cancelled,
                "planned": summary.planned,
                "bytes": summary.bytes,
                "elapsed_s": summary.elapsed_s,
            }),
        ),
        Event::Warning { .. } | Event::EngineLine { .. } => return None,
    };
    let mut object = Map::with_capacity(12);
    object.insert("v".into(), SCHEMA_VERSION.into());
    object.insert("event".into(), name.into());
    object.insert("ts".into(), rfc3339_millis(now).into());
    object.insert("item".into(), item_value(item));
    if let Value::Object(fields) = fields {
        object.extend(fields);
    }
    Some(Value::Object(object).to_string())
}

/// Item IDs are strings (`"1"`), run-wide events have `null`.
fn item_value(item: Option<ItemId>) -> Value {
    item.map_or(Value::Null, |item| Value::String(item.to_string()))
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::events::{
        CollectionRef, ConvertStep, ResolvedEvent, SkipReason, Summary, TrimReport,
    };
    use crate::extract::TransferProgress;
    use crate::format::Format;
    use crate::media::{FailureCode, ItemFailure};

    fn parse(event: &Event<'_>) -> Value {
        let now = UNIX_EPOCH + Duration::from_millis(1_796_567_525_123);
        serde_json::from_str(&json_line(event, now).unwrap()).unwrap()
    }

    #[test]
    fn common_fields_on_every_event() {
        let value = parse(&Event::Started { item: 3 });
        assert_eq!(
            value,
            json!({"v": 1, "event": "started", "ts": "2026-12-06T14:32:05.123Z", "item": "3"})
        );
    }

    #[test]
    fn resolved_carries_item_details() {
        let value = parse(&Event::Resolved(ResolvedEvent {
            item: 1,
            url: "https://v.example/1",
            platform: "Vimeo",
            id: "1",
            title: "Clip",
            uploader: None,
            duration_s: Some(30.5),
            collection: Some(CollectionRef {
                title: "Sets",
                index: 7,
                count: 24,
            }),
            format: Format::Mp3,
            quality: "320k",
            est_bytes: None,
            path: Some(Path::new("/m/Clip.mp3")),
        }));
        assert_eq!(value["uploader"], Value::Null);
        assert_eq!(
            value["collection"],
            json!({"title": "Sets", "index": 7, "count": 24})
        );
        assert_eq!(
            (value["format"].as_str(), value["quality"].as_str()),
            (Some("mp3"), Some("320k"))
        );
        assert_eq!(value["path"], "/m/Clip.mp3");
        assert_eq!(value["duration_s"], 30.5);
    }

    #[test]
    fn progress_converting_done_skipped_failed_and_summary() {
        let progress = parse(&Event::Progress {
            item: 2,
            progress: TransferProgress {
                bytes: 10,
                total_bytes: None,
                speed_bps: 5,
                eta_s: None,
            },
        });
        assert_eq!(progress["total_bytes"], Value::Null);
        assert_eq!(progress["speed_bps"], 5);
        let converting = parse(&Event::Converting {
            item: 2,
            step: ConvertStep::Normalize,
            percent: None,
        });
        assert_eq!(converting["step"], "normalize");
        let done = parse(&Event::Done {
            item: 2,
            path: Path::new("/m/a.mp4"),
            bytes: 99,
            trim: Some(TrimReport {
                start_s: 4.0,
                end_s: 12.0,
            }),
        });
        assert_eq!(done["trim"], json!({"start_s": 4.0, "end_s": 12.0}));
        let skipped = parse(&Event::Skipped {
            item: 2,
            reason: SkipReason::InLibrary,
        });
        assert_eq!(skipped["reason"], "in_library");
        let failure = ItemFailure::new(FailureCode::LibraryError, "cannot write");
        let failed = parse(&Event::Failed {
            item: Some(2),
            url: None,
            failure: &failure,
            path: Some(Path::new("/m/a.mp4")),
        });
        assert_eq!(
            (failed["code"].as_str(), failed["url"].is_null()),
            (Some("library_error"), true)
        );
        assert_eq!(failed["path"], "/m/a.mp4");
        let summary = parse(&Event::Summary(Summary {
            done: 1,
            ..Summary::default()
        }));
        assert_eq!(summary["item"], Value::Null);
        assert_eq!(summary["done"], 1);
        assert_eq!(summary["planned"], 0);
    }

    #[test]
    fn human_only_events_have_no_json() {
        let now = SystemTime::now();
        assert!(
            json_line(
                &Event::Warning {
                    item: None,
                    message: "x"
                },
                now
            )
            .is_none()
        );
        assert!(
            json_line(
                &Event::EngineLine {
                    item: None,
                    line: "x"
                },
                now
            )
            .is_none()
        );
    }
}

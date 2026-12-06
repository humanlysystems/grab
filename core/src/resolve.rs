//! Phase 4 (spec §3.4): sources become queued items. Collections expand in
//! engine order, `--items` applies per collection, duplicates and live
//! streams are settled here.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::cancel::CancelFlag;
use crate::events::{CollectionRef, ItemId};
use crate::extract::{Entry, Extractor, Resolved};
use crate::items::ItemRanges;
use crate::media::{FailureCode, ItemFailure, ItemInfo, Platform};
use crate::run_control::Jobs;
use crate::source::Url;

/// One source in command-line order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceItem {
    Url(Url),
    /// A link-file or stdin line that is not a URL (spec §3.3).
    Invalid {
        origin: String,
        line_number: usize,
        text: String,
    },
}

/// Where a collection item sits in its collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionPlace {
    pub title: String,
    pub index: u32,
    pub count: u32,
}

impl CollectionPlace {
    pub fn as_ref(&self) -> CollectionRef<'_> {
        CollectionRef {
            title: &self.title,
            index: self.index,
            count: self.count,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedItem {
    pub info: ItemInfo,
    pub collection: Option<CollectionPlace>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum QueueState {
    Ready(Box<ResolvedItem>),
    Duplicate(Box<ResolvedItem>),
    Failed(ItemFailure),
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueueItem {
    pub id: ItemId,
    /// The URL the item came from; `None` for invalid link lines.
    pub url: Option<String>,
    pub state: QueueState,
}

pub struct ResolveOptions<'a> {
    pub items: Option<&'a ItemRanges>,
    /// Threads fetching collection entries at the same time.
    pub jobs: Jobs,
    pub cancel: &'a CancelFlag,
}

/// Work found while walking the sources, before details are fetched.
enum Pending {
    Failed(Option<String>, ItemFailure),
    Ready(Box<ResolvedItem>),
    Fetch(Entry, CollectionPlace),
    /// Same platform and ID as the queue entry at this index.
    DuplicateOf(usize, Option<CollectionPlace>, String),
}

/// Resolves every source. Warnings go to `warn` as they are found.
pub fn resolve_sources(
    extractor: &dyn Extractor,
    sources: &[SourceItem],
    options: &ResolveOptions<'_>,
    warn: &mut dyn FnMut(String),
) -> Vec<QueueItem> {
    let mut pending: Vec<Pending> = Vec::new();
    let mut saw_collection = false;
    for source in sources {
        match source {
            SourceItem::Invalid {
                origin,
                line_number,
                text,
            } => pending.push(Pending::Failed(
                None,
                ItemFailure::new(
                    FailureCode::InvalidSource,
                    format!("{origin} line {line_number} is not a URL: {text}"),
                ),
            )),
            SourceItem::Url(url) => {
                saw_collection |= expand_source(extractor, url, options, &mut pending, warn);
            }
        }
    }
    if options.items.is_some() && !saw_collection {
        warn("--items ignored: no collection in this run".to_owned());
    }
    mark_duplicates(&mut pending);
    let fetched = fetch_entries(extractor, &pending, options);
    finish_queue(pending, fetched)
}

/// Adds one URL's items; returns whether it was a collection.
fn expand_source(
    extractor: &dyn Extractor,
    url: &Url,
    options: &ResolveOptions<'_>,
    pending: &mut Vec<Pending>,
    warn: &mut dyn FnMut(String),
) -> bool {
    // copy: the URL text is kept for the item's events
    let url_text = url.as_str().to_owned();
    if options.cancel.is_cancelled() {
        pending.push(Pending::Failed(Some(url_text), cancelled()));
        return false;
    }
    match extractor.resolve(url, options.cancel) {
        Err(failure) => {
            pending.push(Pending::Failed(Some(url_text), failure));
            false
        }
        Ok(Resolved::Single(info)) => {
            pending.push(ready_or_unavailable(*info, None, url_text));
            false
        }
        Ok(Resolved::Collection(collection)) => {
            let count = u32::try_from(collection.entries.len()).unwrap_or(u32::MAX);
            let label = if collection.title.is_empty() {
                url.as_str()
            } else {
                &collection.title
            };
            if count == 0 {
                warn(format!("{label}: the collection has no items"));
                return true;
            }
            let before = pending.len();
            for (position, entry) in (1..=count).zip(collection.entries) {
                if options
                    .items
                    .is_some_and(|ranges| !ranges.contains(position))
                {
                    continue;
                }
                let place = CollectionPlace {
                    title: collection.title.clone(),
                    index: position,
                    count,
                };
                pending.push(match entry {
                    None => Pending::Failed(
                        None,
                        ItemFailure::new(
                            FailureCode::Unavailable,
                            format!("item {position} of {label} is unavailable"),
                        ),
                    ),
                    Some(entry) if !entry.live.is_downloadable() => {
                        Pending::Failed(Some(entry.url), live_failure())
                    }
                    Some(entry) => Pending::Fetch(entry, place),
                });
            }
            if pending.len() == before {
                warn(format!("--items selected nothing from {label}"));
            }
            true
        }
    }
}

fn ready_or_unavailable(
    info: ItemInfo,
    collection: Option<CollectionPlace>,
    url: String,
) -> Pending {
    if info.live.is_downloadable() {
        Pending::Ready(Box::new(ResolvedItem { info, collection }))
    } else {
        Pending::Failed(Some(url), live_failure())
    }
}

fn live_failure() -> ItemFailure {
    ItemFailure::new(
        FailureCode::Unavailable,
        "live streams and upcoming broadcasts cannot be downloaded",
    )
}

fn cancelled() -> ItemFailure {
    ItemFailure::new(FailureCode::Cancelled, "cancelled")
}

/// Same platform and video ID: the first occurrence is kept (spec §3.4).
fn mark_duplicates(pending: &mut [Pending]) {
    let mut first_seen: HashMap<(Platform, String), usize> = HashMap::new();
    for (index, slot) in pending.iter_mut().enumerate() {
        let (key, place, url) = match &*slot {
            Pending::Ready(item) => (
                (item.info.platform(), item.info.id.clone()),
                item.collection.clone(),
                &item.info.url,
            ),
            Pending::Fetch(entry, place) => (
                (entry.platform.clone(), entry.id.clone()),
                Some(place.clone()),
                &entry.url,
            ),
            _ => continue,
        };
        match first_seen.get(&key) {
            // copy: the duplicate keeps its own URL for its events
            Some(&original) => *slot = Pending::DuplicateOf(original, place, url.clone()),
            None => {
                first_seen.insert(key, index);
            }
        }
    }
}

/// Fetches collection entries on `jobs` threads; results by pending index.
fn fetch_entries(
    extractor: &dyn Extractor,
    pending: &[Pending],
    options: &ResolveOptions<'_>,
) -> Vec<Option<Result<ItemInfo, ItemFailure>>> {
    let work: Vec<(usize, &Entry)> = pending
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            Pending::Fetch(entry, _) => Some((index, entry)),
            _ => None,
        })
        .collect();
    let results: Mutex<Vec<Option<Result<ItemInfo, ItemFailure>>>> =
        Mutex::new(vec![None; pending.len()]);
    let next = AtomicUsize::new(0);
    let workers = usize::from(options.jobs.get()).min(work.len());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some((index, entry)) = work.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let result = if options.cancel.is_cancelled() {
                        Err(cancelled())
                    } else {
                        extractor.fetch(entry, options.cancel)
                    };
                    results
                        .lock()
                        .expect("no worker panics while holding the lock")[*index] = Some(result);
                }
            });
        }
    });
    results.into_inner().expect("workers have finished")
}

fn finish_queue(
    pending: Vec<Pending>,
    mut fetched: Vec<Option<Result<ItemInfo, ItemFailure>>>,
) -> Vec<QueueItem> {
    let mut queue: Vec<QueueItem> = Vec::with_capacity(pending.len());
    for (index, item) in pending.into_iter().enumerate() {
        let id = ItemId::try_from(index + 1).unwrap_or(ItemId::MAX);
        let (url, state) = match item {
            Pending::Failed(url, failure) => (url, QueueState::Failed(failure)),
            Pending::Ready(item) => (Some(item.info.url.clone()), QueueState::Ready(item)),
            Pending::Fetch(entry, place) => {
                match fetched[index].take().unwrap_or_else(|| Err(cancelled())) {
                    Ok(info) => match ready_or_unavailable(info, Some(place), entry.url.clone()) {
                        Pending::Ready(item) => (Some(entry.url), QueueState::Ready(item)),
                        Pending::Failed(url, failure) => (url, QueueState::Failed(failure)),
                        _ => unreachable!("ready_or_unavailable returns Ready or Failed"),
                    },
                    Err(failure) => (Some(entry.url), QueueState::Failed(failure)),
                }
            }
            Pending::DuplicateOf(original, place, url) => {
                let state = match &queue[original].state {
                    QueueState::Ready(item) => QueueState::Duplicate(Box::new(ResolvedItem {
                        info: item.info.clone(),
                        collection: place,
                    })),
                    QueueState::Duplicate(_) => unreachable!("an original is never a duplicate"),
                    // Without details there is nothing to report as resolved.
                    QueueState::Failed(failure) => QueueState::Failed(failure.clone()),
                };
                (Some(url), state)
            }
        };
        queue.push(QueueItem { id, url, state });
    }
    queue
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{Collection, TransferObserver, TransferRequest, TransferredFiles};
    use crate::media::LiveStatus;

    /// Sources by URL; collection entries fetched by entry URL.
    #[derive(Default)]
    struct FakeSites {
        sources: HashMap<String, Result<Resolved, ItemFailure>>,
        items: HashMap<String, ItemInfo>,
    }

    impl Extractor for FakeSites {
        fn resolve(&self, url: &Url, _: &CancelFlag) -> Result<Resolved, ItemFailure> {
            self.sources[url.as_str()].clone()
        }

        fn fetch(&self, entry: &Entry, _: &CancelFlag) -> Result<ItemInfo, ItemFailure> {
            self.items
                .get(&entry.url)
                .cloned()
                .ok_or_else(|| ItemFailure::new(FailureCode::Private, "private"))
        }

        fn transfer(
            &self,
            _: &TransferRequest<'_>,
            _: &mut dyn TransferObserver,
            _: &CancelFlag,
        ) -> Result<TransferredFiles, ItemFailure> {
            unreachable!("resolution never transfers")
        }
    }

    fn info(id: &str) -> ItemInfo {
        ItemInfo {
            platform: Some(Platform::from_site_name("Youtube")),
            id: id.to_owned(),
            url: format!("https://y.example/{id}"),
            title: format!("title {id}"),
            ..ItemInfo::default()
        }
    }

    fn entry(id: &str) -> Entry {
        Entry {
            platform: Platform::from_site_name("Youtube"),
            id: id.to_owned(),
            url: format!("https://y.example/{id}"),
            title: None,
            live: LiveStatus::NotLive,
        }
    }

    fn url(text: &str) -> SourceItem {
        SourceItem::Url(text.parse().unwrap())
    }

    fn run(
        sites: &FakeSites,
        sources: &[SourceItem],
        items: Option<&str>,
    ) -> (Vec<QueueItem>, Vec<String>) {
        let ranges = items.map(|text| text.parse::<ItemRanges>().unwrap());
        let cancel = CancelFlag::new();
        let options = ResolveOptions {
            items: ranges.as_ref(),
            jobs: "3".parse().unwrap(),
            cancel: &cancel,
        };
        let mut warnings = Vec::new();
        let queue = resolve_sources(sites, sources, &options, &mut |warning| {
            warnings.push(warning)
        });
        (queue, warnings)
    }

    fn summary(queue: &[QueueItem]) -> Vec<String> {
        queue
            .iter()
            .map(|item| match &item.state {
                QueueState::Ready(resolved) => match &resolved.collection {
                    Some(place) => format!("{}:{}@{}", item.id, resolved.info.id, place.index),
                    None => format!("{}:{}", item.id, resolved.info.id),
                },
                QueueState::Duplicate(resolved) => format!("{}:dup {}", item.id, resolved.info.id),
                QueueState::Failed(failure) => format!("{}:{}", item.id, failure.code),
            })
            .collect()
    }

    fn playlist(sites: &mut FakeSites, address: &str, ids: &[Option<&str>]) {
        let entries = ids.iter().map(|id| id.map(entry)).collect();
        sites.sources.insert(
            address.to_owned(),
            Ok(Resolved::Collection(Collection {
                title: "Sets".to_owned(),
                entries,
            })),
        );
        for id in ids.iter().flatten() {
            sites
                .items
                .insert(format!("https://y.example/{id}"), info(id));
        }
    }

    #[test]
    fn queue_follows_source_order_with_ids_for_every_item() {
        let mut sites = FakeSites::default();
        sites.sources.insert(
            "https://a.example/".to_owned(),
            Ok(Resolved::Single(Box::new(info("a")))),
        );
        playlist(&mut sites, "https://p.example/", &[Some("p1"), Some("p2")]);
        sites.sources.insert(
            "https://gone.example/".to_owned(),
            Err(ItemFailure::new(FailureCode::UnsupportedUrl, "unsupported")),
        );
        let invalid = SourceItem::Invalid {
            origin: "links.txt".to_owned(),
            line_number: 3,
            text: "nope".to_owned(),
        };
        let sources = [
            url("https://a.example/"),
            invalid,
            url("https://p.example/"),
            url("https://gone.example/"),
        ];
        let (queue, warnings) = run(&sites, &sources, None);
        assert_eq!(
            summary(&queue),
            [
                "1:a",
                "2:invalid_source",
                "3:p1@1",
                "4:p2@2",
                "5:unsupported_url"
            ]
        );
        assert!(warnings.is_empty());
        assert_eq!(queue[1].url, None);
        assert_eq!(queue[4].url.as_deref(), Some("https://gone.example/"));
    }

    #[test]
    fn items_select_original_positions_including_unavailable_entries() {
        let mut sites = FakeSites::default();
        playlist(
            &mut sites,
            "https://p.example/",
            &[Some("a"), None, Some("c"), Some("d")],
        );
        let (queue, _) = run(&sites, &[url("https://p.example/")], Some("2-3"));
        assert_eq!(summary(&queue), ["1:unavailable", "2:c@3"]);
    }

    #[test]
    fn items_warnings_for_empty_selection_and_no_collection() {
        let mut sites = FakeSites::default();
        playlist(&mut sites, "https://p.example/", &[Some("a")]);
        let (queue, warnings) = run(&sites, &[url("https://p.example/")], Some("5-"));
        assert!(queue.is_empty());
        assert_eq!(warnings, ["--items selected nothing from Sets"]);

        sites.sources.insert(
            "https://a.example/".to_owned(),
            Ok(Resolved::Single(Box::new(info("a")))),
        );
        let (_, warnings) = run(&sites, &[url("https://a.example/")], Some("1"));
        assert_eq!(warnings, ["--items ignored: no collection in this run"]);
    }

    #[test]
    fn empty_collection_warns_and_adds_nothing() {
        let mut sites = FakeSites::default();
        playlist(&mut sites, "https://p.example/", &[]);
        let (queue, warnings) = run(&sites, &[url("https://p.example/")], None);
        assert!(queue.is_empty());
        assert_eq!(warnings, ["Sets: the collection has no items"]);
    }

    #[test]
    fn duplicates_keep_the_first_occurrence() {
        let mut sites = FakeSites::default();
        playlist(&mut sites, "https://p.example/", &[Some("a"), Some("b")]);
        sites.sources.insert(
            "https://b.example/".to_owned(),
            Ok(Resolved::Single(Box::new(info("b")))),
        );
        let sources = [url("https://b.example/"), url("https://p.example/")];
        let (queue, _) = run(&sites, &sources, None);
        assert_eq!(summary(&queue), ["1:b", "2:a@1", "3:dup b"]);
        let QueueState::Duplicate(duplicate) = &queue[2].state else {
            panic!("expected a duplicate");
        };
        assert_eq!(
            duplicate.collection.as_ref().map(|place| place.index),
            Some(2)
        );
    }

    #[test]
    fn live_and_upcoming_items_are_unavailable() {
        let mut sites = FakeSites::default();
        let mut live = info("live");
        live.live = LiveStatus::IsLive;
        sites.sources.insert(
            "https://l.example/".to_owned(),
            Ok(Resolved::Single(Box::new(live))),
        );
        let mut upcoming = entry("soon");
        upcoming.live = LiveStatus::IsUpcoming;
        sites.sources.insert(
            "https://p.example/".to_owned(),
            Ok(Resolved::Collection(Collection {
                title: "Sets".to_owned(),
                entries: vec![Some(upcoming)],
            })),
        );
        let sources = [url("https://l.example/"), url("https://p.example/")];
        let (queue, _) = run(&sites, &sources, None);
        assert_eq!(summary(&queue), ["1:unavailable", "2:unavailable"]);
    }

    #[test]
    fn failed_entry_fetch_becomes_a_failed_item() {
        let mut sites = FakeSites::default();
        playlist(&mut sites, "https://p.example/", &[Some("a"), Some("b")]);
        sites.items.remove("https://y.example/b");
        let (queue, _) = run(&sites, &[url("https://p.example/")], None);
        assert_eq!(summary(&queue), ["1:a@1", "2:private"]);
    }
}

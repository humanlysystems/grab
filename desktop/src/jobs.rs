//! The desktop download queue. Every item runs as its own core run with its
//! own cancel flag, so one item can be paused, resumed or removed without
//! touching the others. At most `slots` items run at the same time.
//!
//! Pause cancels the item's run and keeps its work folder; resume queues it
//! again and the core resumes the partial download (spec §8.6).

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use grabbr::cancel::CancelFlag;
use grabbr::events::{Event, EventSink, ItemId, Summary};
use grabbr::media::FailureCode;
use grabbr::resolve::{QueueItem, QueueState};
use serde::Serialize;

use crate::options::GrabOptions;

pub type JobId = ItemId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Waiting,
    Running,
    Paused,
    Done,
    Skipped,
    Failed,
    /// Sent once when a job leaves the queue, so views can drop it.
    Removed,
}

impl JobState {
    fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Skipped | Self::Failed)
    }
}

/// What the webview shows for one job.
#[derive(Debug, Clone, Serialize)]
pub struct JobView {
    pub id: JobId,
    pub url: String,
    pub title: String,
    pub platform: String,
    pub thumbnail: Option<String>,
    pub duration_s: Option<f64>,
    pub format: &'static str,
    /// `1080p`, `320k` once planned; the requested quality before that.
    pub quality: String,
    pub state: JobState,
    pub bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub eta_s: Option<f64>,
    /// Conversion step while processing (`merge`, `mp3`, …).
    pub step: Option<&'static str>,
    pub percent: Option<f64>,
    pub path: Option<String>,
    pub final_bytes: u64,
    pub message: Option<String>,
    pub code: Option<&'static str>,
}

impl JobView {
    /// A queued item before its run starts.
    pub fn waiting(item: &QueueItem, format: &'static str, quality: String) -> Self {
        let (title, platform, thumbnail, duration_s) = match &item.state {
            QueueState::Ready(ready) => (
                ready.info.title.clone(),
                ready.info.platform().as_str().to_owned(),
                grabbr::select::largest_thumbnail(&ready.info.thumbnails)
                    .map(|thumb| thumb.url.clone()),
                ready.info.duration_s,
            ),
            _ => (String::new(), String::new(), None, None),
        };
        Self {
            id: item.id,
            url: item.url.clone().unwrap_or_default(),
            title,
            platform,
            thumbnail,
            duration_s,
            format,
            quality,
            state: JobState::Waiting,
            bytes: 0,
            total_bytes: None,
            speed_bps: 0,
            eta_s: None,
            step: None,
            percent: None,
            path: None,
            final_bytes: 0,
            message: None,
            code: None,
        }
    }

    fn reset_progress(&mut self) {
        self.bytes = 0;
        self.total_bytes = None;
        self.speed_bps = 0;
        self.eta_s = None;
        self.step = None;
        self.percent = None;
        self.message = None;
        self.code = None;
    }
}

/// What a job needs to run.
#[derive(Debug, Clone)]
pub struct JobRequest {
    pub item: QueueItem,
    pub options: GrabOptions,
}

/// Runs one queue item to its end. The real one calls the core run; tests
/// use a fake.
pub trait Runner: Send + Sync + 'static {
    fn run(&self, request: &JobRequest, cancel: &CancelFlag, sink: &dyn EventSink) -> Summary;
}

/// Called after every change to a job, outside the queue lock.
pub type Notify = Arc<dyn Fn(&JobView) + Send + Sync>;

/// Why a running job was cancelled by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Pause,
    Remove,
}

struct Job {
    view: JobView,
    request: Arc<JobRequest>,
    cancel: CancelFlag,
    stop: Option<Stop>,
}

struct Inner {
    jobs: Vec<Job>,
    next_id: JobId,
    slots: usize,
}

pub struct Queue {
    inner: Mutex<Inner>,
    runner: Arc<dyn Runner>,
    notify: Notify,
}

impl Queue {
    pub fn new(runner: Arc<dyn Runner>, notify: Notify, slots: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                jobs: Vec::new(),
                next_id: 1,
                slots: slots.max(1),
            }),
            runner,
            notify,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .expect("no queue operation panics while holding the lock")
    }

    pub fn snapshot(&self) -> Vec<JobView> {
        self.lock()
            .jobs
            .iter()
            .map(|job| job.view.clone())
            .collect()
    }

    /// Queues items in order. Their run-local IDs are replaced with queue
    /// IDs, so events from different runs never share an ID.
    pub fn add(
        self: &Arc<Self>,
        items: Vec<QueueItem>,
        options: &GrabOptions,
        label: (&'static str, String),
    ) -> Vec<JobId> {
        let mut added = Vec::with_capacity(items.len());
        {
            let mut inner = self.lock();
            for mut item in items {
                item.id = inner.next_id;
                inner.next_id += 1;
                let view = JobView::waiting(&item, label.0, label.1.clone());
                added.push(view.clone());
                inner.jobs.push(Job {
                    view,
                    request: Arc::new(JobRequest {
                        item,
                        options: options.clone(),
                    }),
                    cancel: CancelFlag::new(),
                    stop: None,
                });
            }
        }
        added.iter().for_each(|view| (self.notify)(view));
        self.pump();
        added.iter().map(|view| view.id).collect()
    }

    pub fn set_slots(self: &Arc<Self>, slots: usize) {
        self.lock().slots = slots.max(1);
        self.pump();
    }

    pub fn pause(self: &Arc<Self>, id: JobId) {
        self.change(id, |job| match job.view.state {
            JobState::Waiting => {
                job.view.state = JobState::Paused;
                true
            }
            JobState::Running if job.stop.is_none() => {
                job.stop = Some(Stop::Pause);
                job.cancel.cancel();
                false
            }
            _ => false,
        });
    }

    pub fn resume(self: &Arc<Self>, id: JobId) {
        self.change(id, |job| {
            if job.view.state != JobState::Paused {
                return false;
            }
            job.view.state = JobState::Waiting;
            job.view.speed_bps = 0;
            job.view.eta_s = None;
            true
        });
        self.pump();
    }

    /// Failed items start again from the beginning of their run.
    pub fn retry(self: &Arc<Self>, id: JobId) {
        self.change(id, |job| {
            if job.view.state != JobState::Failed {
                return false;
            }
            job.view.state = JobState::Waiting;
            job.view.reset_progress();
            true
        });
        self.pump();
    }

    // The ids are collected first so the lock is released before `pause`
    // and `resume` take it again; iterating under the guard would deadlock.
    #[allow(clippy::needless_collect)]
    pub fn pause_all(self: &Arc<Self>) {
        let ids: Vec<JobId> = self.lock().jobs.iter().map(|job| job.view.id).collect();
        ids.into_iter().for_each(|id| self.pause(id));
    }

    #[allow(clippy::needless_collect)] // lock released first, as in `pause_all`
    pub fn resume_all(self: &Arc<Self>) {
        let ids: Vec<JobId> = self.lock().jobs.iter().map(|job| job.view.id).collect();
        ids.into_iter().for_each(|id| self.resume(id));
    }

    /// A running job is cancelled first and leaves when its run has stopped.
    pub fn remove(self: &Arc<Self>, id: JobId) {
        let removed = {
            let mut inner = self.lock();
            let Some(index) = inner.jobs.iter().position(|job| job.view.id == id) else {
                return;
            };
            let job = &mut inner.jobs[index];
            if job.view.state == JobState::Running {
                job.stop = Some(Stop::Remove);
                job.cancel.cancel();
                None
            } else {
                let mut job = inner.jobs.remove(index);
                job.view.state = JobState::Removed;
                Some(job.view)
            }
        };
        if let Some(view) = removed {
            (self.notify)(&view);
        }
    }

    pub fn clear_finished(self: &Arc<Self>) {
        let removed: Vec<JobView> = {
            let mut inner = self.lock();
            let (finished, kept) = std::mem::take(&mut inner.jobs)
                .into_iter()
                .partition(|job| job.view.state.is_finished());
            inner.jobs = kept;
            finished
                .into_iter()
                .map(|mut job: Job| {
                    job.view.state = JobState::Removed;
                    job.view
                })
                .collect()
        };
        removed.iter().for_each(|view| (self.notify)(view));
    }

    /// Pauses everything and waits until no run is left, or `timeout`.
    pub fn stop_all(self: &Arc<Self>, timeout: std::time::Duration) {
        self.pause_all();
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            let running = self
                .lock()
                .jobs
                .iter()
                .any(|job| job.view.state == JobState::Running);
            if !running {
                return;
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Paths of finished files, which the webview may open or reveal.
    pub fn finished_paths(&self) -> Vec<String> {
        self.lock()
            .jobs
            .iter()
            .filter(|job| job.view.state == JobState::Done)
            .filter_map(|job| job.view.path.clone())
            .collect()
    }

    /// Applies `update` to one job; notifies when it reports a change.
    fn change(&self, id: JobId, update: impl FnOnce(&mut Job) -> bool) {
        let view = {
            let mut inner = self.lock();
            let Some(job) = inner.jobs.iter_mut().find(|job| job.view.id == id) else {
                return;
            };
            update(job).then(|| job.view.clone())
        };
        if let Some(view) = view {
            (self.notify)(&view);
        }
    }

    /// Starts waiting jobs, in queue order, while slots are free.
    fn pump(self: &Arc<Self>) {
        let started: Vec<(JobView, Arc<JobRequest>, CancelFlag)> = {
            let mut inner = self.lock();
            let running = inner
                .jobs
                .iter()
                .filter(|job| job.view.state == JobState::Running)
                .count();
            let free = inner.slots.saturating_sub(running);
            inner
                .jobs
                .iter_mut()
                .filter(|job| job.view.state == JobState::Waiting)
                .take(free)
                .map(|job| {
                    job.view.state = JobState::Running;
                    job.stop = None;
                    // A fresh flag: the previous one stays cancelled after a pause.
                    job.cancel = CancelFlag::new();
                    (
                        job.view.clone(),
                        Arc::clone(&job.request),
                        job.cancel.clone(),
                    )
                })
                .collect()
        };
        for (view, request, cancel) in started {
            (self.notify)(&view);
            let queue = Arc::clone(self);
            thread::spawn(move || {
                let sink = JobSink {
                    queue: &queue,
                    id: view.id,
                };
                let summary = queue.runner.run(&request, &cancel, &sink);
                queue.finish(view.id, &summary);
            });
        }
    }

    fn finish(self: &Arc<Self>, id: JobId, summary: &Summary) {
        let view = {
            let mut inner = self.lock();
            let Some(index) = inner.jobs.iter().position(|job| job.view.id == id) else {
                return;
            };
            let job = &mut inner.jobs[index];
            match job.stop.take() {
                Some(Stop::Remove) => {
                    let mut job = inner.jobs.remove(index);
                    job.view.state = JobState::Removed;
                    Some(job.view)
                }
                Some(Stop::Pause) => {
                    job.view.state = JobState::Paused;
                    job.view.step = None;
                    Some(job.view.clone())
                }
                None if job.view.state == JobState::Running => {
                    // The run ended without a terminal event for the item.
                    job.view.state = JobState::Failed;
                    job.view.code = Some(FailureCode::EngineError.as_str());
                    job.view.message = Some(format!(
                        "the run ended without a result ({} failed, {} cancelled)",
                        summary.failed, summary.cancelled
                    ));
                    Some(job.view.clone())
                }
                None => None,
            }
        };
        if let Some(view) = view {
            (self.notify)(&view);
        }
        self.pump();
    }
}

/// Turns core events of one run into changes of its job.
struct JobSink<'q> {
    queue: &'q Arc<Queue>,
    id: JobId,
}

impl EventSink for JobSink<'_> {
    fn emit(&self, event: &Event<'_>) {
        self.queue.change(self.id, |job| apply_event(job, event));
    }
}

fn apply_event(job: &mut Job, event: &Event<'_>) -> bool {
    let view = &mut job.view;
    match event {
        Event::Resolved(resolved) => {
            // copy: the label outlives the event
            view.quality = resolved.quality.to_owned();
            view.path = resolved
                .path
                .map(|path| path.to_string_lossy().into_owned());
        }
        Event::Started { .. } => view.state = JobState::Running,
        Event::Progress { progress, .. } => {
            view.bytes = progress.bytes;
            view.total_bytes = progress.total_bytes;
            view.speed_bps = progress.speed_bps;
            view.eta_s = progress.eta_s;
        }
        Event::Converting { step, percent, .. } => {
            view.step = Some(step.as_str());
            view.percent = *percent;
        }
        Event::Done { path, bytes, .. } => {
            view.state = JobState::Done;
            view.step = None;
            view.path = Some(path.to_string_lossy().into_owned());
            view.final_bytes = *bytes;
        }
        Event::Skipped { reason, .. } => {
            view.state = JobState::Skipped;
            view.message = Some(reason.as_str().replace('_', " "));
        }
        // A cancellation the user asked for ends as paused or removed.
        Event::Failed { failure, .. }
            if failure.code == FailureCode::Cancelled && job.stop.is_some() =>
        {
            return false;
        }
        Event::Failed { failure, .. } => {
            view.state = JobState::Failed;
            view.step = None;
            view.code = Some(failure.code.as_str());
            view.message = Some(failure.message.clone());
        }
        Event::Warning { .. } | Event::EngineLine { .. } | Event::Summary(_) => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use grabbr::media::ItemFailure;

    use super::*;

    /// Each run waits until the test sets its outcome (true = done), or for
    /// cancellation.
    #[derive(Default)]
    struct FakeRunner {
        outcomes: Mutex<HashMap<JobId, bool>>,
    }

    impl FakeRunner {
        fn finish(&self, id: JobId, succeed: bool) {
            self.outcomes.lock().unwrap().insert(id, succeed);
        }
    }

    impl Runner for FakeRunner {
        fn run(&self, request: &JobRequest, cancel: &CancelFlag, sink: &dyn EventSink) -> Summary {
            let id = request.item.id;
            sink.emit(&Event::Started { item: id });
            loop {
                if cancel.is_cancelled() {
                    let failure = ItemFailure::new(FailureCode::Cancelled, "cancelled");
                    sink.emit(&Event::Failed {
                        item: Some(id),
                        url: None,
                        failure: &failure,
                        path: None,
                    });
                    return Summary {
                        cancelled: 1,
                        ..Summary::default()
                    };
                }
                let outcome = self.outcomes.lock().unwrap().remove(&id);
                match outcome {
                    Some(succeed) => {
                        if succeed {
                            let path = std::path::Path::new("/m/a.mp4");
                            sink.emit(&Event::Done {
                                item: id,
                                path,
                                bytes: 7,
                                trim: None,
                            });
                            return Summary {
                                done: 1,
                                ..Summary::default()
                            };
                        }
                        let failure = ItemFailure::new(FailureCode::Network, "timed out");
                        sink.emit(&Event::Failed {
                            item: Some(id),
                            url: None,
                            failure: &failure,
                            path: None,
                        });
                        return Summary {
                            failed: 1,
                            ..Summary::default()
                        };
                    }
                    None => thread::sleep(Duration::from_millis(2)),
                }
            }
        }
    }

    fn queue(slots: usize) -> (Arc<Queue>, Arc<FakeRunner>) {
        let runner = Arc::new(FakeRunner::default());
        let queue = Queue::new(
            Arc::clone(&runner) as Arc<dyn Runner>,
            Arc::new(|_: &JobView| {}),
            slots,
        );
        (queue, runner)
    }

    fn item() -> QueueItem {
        QueueItem {
            id: 99,
            url: Some("https://v.example/1".to_owned()),
            state: QueueState::Failed(ItemFailure::new(FailureCode::Private, "x")),
        }
    }

    fn states(queue: &Queue) -> Vec<JobState> {
        queue.snapshot().iter().map(|view| view.state).collect()
    }

    fn wait_for(queue: &Queue, expected: &[JobState]) {
        for _ in 0..400 {
            if states(queue) == expected {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("states {:?}, expected {expected:?}", states(queue));
    }

    fn label() -> (&'static str, String) {
        ("mp4", "1080p".to_owned())
    }

    #[test]
    fn runs_at_most_slots_jobs_and_renumbers_ids() {
        let (queue, commands) = queue(2);
        let ids = queue.add(
            vec![item(), item(), item()],
            &GrabOptions::default(),
            label(),
        );
        assert_eq!(ids, [1, 2, 3]);
        use JobState::{Done, Running, Waiting};
        wait_for(&queue, &[Running, Running, Waiting]);
        commands.finish(1, true);
        wait_for(&queue, &[Done, Running, Running]);
        assert_eq!(queue.finished_paths(), ["/m/a.mp4"]);
    }

    #[test]
    fn pause_resume_and_remove_a_running_job() {
        let (queue, commands) = queue(1);
        queue.add(vec![item(), item()], &GrabOptions::default(), label());
        use JobState::{Paused, Running, Waiting};
        wait_for(&queue, &[Running, Waiting]);
        queue.pause(1);
        wait_for(&queue, &[Paused, Running]);
        queue.resume(1);
        wait_for(&queue, &[Waiting, Running]);
        queue.remove(2);
        wait_for(&queue, &[Running]);
        commands.finish(1, true);
        wait_for(&queue, &[JobState::Done]);
    }

    #[test]
    fn failed_jobs_can_be_retried_and_finished_ones_cleared() {
        let (queue, commands) = queue(1);
        queue.add(vec![item()], &GrabOptions::default(), label());
        wait_for(&queue, &[JobState::Running]);
        commands.finish(1, false);
        wait_for(&queue, &[JobState::Failed]);
        assert_eq!(queue.snapshot()[0].code, Some("network"));
        queue.retry(1);
        wait_for(&queue, &[JobState::Running]);
        commands.finish(1, true);
        wait_for(&queue, &[JobState::Done]);
        queue.clear_finished();
        assert!(queue.snapshot().is_empty());
    }

    #[test]
    fn pause_all_holds_waiting_jobs_too() {
        let (queue, _commands) = queue(1);
        queue.add(vec![item(), item()], &GrabOptions::default(), label());
        wait_for(&queue, &[JobState::Running, JobState::Waiting]);
        queue.pause_all();
        wait_for(&queue, &[JobState::Paused, JobState::Paused]);
        queue.resume_all();
        wait_for(&queue, &[JobState::Running, JobState::Waiting]);
    }
}

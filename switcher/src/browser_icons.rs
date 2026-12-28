use crate::model::{PageId, SessionGeneration};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};

use crate::model::WindowKey;
use crate::{
    Event, STOP, favicons,
    model::Session,
    native::{DocumentTarget, Tracker},
    ui::{PageBinding, Ui},
};

struct Read {
    generation: SessionGeneration,
    target: DocumentTarget,
    cancelled: Arc<AtomicBool>,
}

impl Read {
    fn current(&self, generation: Option<SessionGeneration>) -> bool {
        generation == Some(self.generation) && !self.cancelled.load(Ordering::Relaxed)
    }
}

pub struct Document {
    read: Read,
    result: Result<Option<String>>,
}

struct Reader {
    requests: Option<SyncSender<Read>>,
    thread: Option<JoinHandle<()>>,
    active: Option<Arc<AtomicBool>>,
    stopping: Arc<AtomicBool>,
}

impl Reader {
    fn start(
        events: SyncSender<Event>,
        read: impl Fn(DocumentTarget, &AtomicBool) -> Result<Option<String>> + Send + 'static,
    ) -> Self {
        let (requests, receiver) = sync_channel::<Read>(1);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let thread = std::thread::spawn(move || {
            for job in receiver {
                if stop.load(Ordering::Relaxed) || STOP.load(Ordering::Relaxed) {
                    break;
                }
                let result = objc::rc::autoreleasepool(|| read(job.target, &job.cancelled));
                if stop.load(Ordering::Relaxed) || STOP.load(Ordering::Relaxed) {
                    break;
                }
                if events
                    .try_send(Event::BrowserDocument(Document { read: job, result }))
                    .is_err()
                {
                    eprintln!("tiny-switcher: browser document queue full or closed; stopping");
                    STOP.store(true, Ordering::Relaxed);
                    break;
                }
            }
        });
        Self {
            requests: Some(requests),
            thread: Some(thread),
            active: None,
            stopping,
        }
    }

    fn submit(&mut self, generation: SessionGeneration, target: DocumentTarget) -> Result<()> {
        ensure!(
            self.active.is_none(),
            "Browser document read already active"
        );
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = Read {
            generation,
            target,
            cancelled: Arc::clone(&cancelled),
        };
        self.requests
            .as_ref()
            .expect("reader exists until drop")
            .try_send(job)
            .map_err(|_| anyhow::anyhow!("Browser document worker busy or stopped"))?;
        self.active = Some(cancelled);
        Ok(())
    }

    fn cancel(&self) {
        if let Some(cancelled) = &self.active {
            cancelled.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.cancel();
        self.requests.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("tiny-switcher: browser document worker panicked");
        }
    }
}

#[derive(Default)]
struct Batches {
    latest: HashMap<WindowKey, favicons::WindowRequest>,
    pending: VecDeque<WindowKey>,
    retries: Retries<WindowKey>,
    draining: bool,
}

impl Batches {
    fn update(
        &mut self,
        windows: Vec<favicons::WindowRequest>,
        decode: &mut DecodeRetries,
        now: Instant,
    ) -> Vec<PageBinding> {
        let mut bindings = Vec::new();
        let pages: HashSet<_> = windows.iter().filter_map(|window| window.page_id).collect();
        let mut queued: HashSet<_> = self.pending.iter().copied().collect();
        let mut latest = HashMap::with_capacity(windows.len());
        for window in windows {
            let previous = self.latest.get(&window.key);
            if previous.is_none_or(|old| old.page_id != window.page_id) {
                bindings.push(PageBinding {
                    pid: window.key.pid,
                    window_id: window.key.id,
                    page_id: window.page_id,
                });
            }
            let changed = previous != Some(&window);
            if changed {
                self.retries.entries.remove(&window.key);
            }
            let due = self.retries.take_due(&window.key, now);
            let reload = window
                .page_id
                .is_some_and(|page| decode.take_due(&page, now));
            if (reload || changed || due) && queued.insert(window.key) {
                self.pending.push_back(window.key);
            }
            latest.insert(window.key, window);
        }
        decode.retain(|page| pages.contains(page));
        self.pending.retain(|key| latest.contains_key(key));
        self.retries.retain(|key| latest.contains_key(key));
        self.latest = latest;
        bindings
    }

    fn accept(&mut self, loaded: favicons::Batch, now: Instant) -> Vec<favicons::Icon> {
        let mut icons = Vec::new();
        let mut requests = loaded.request.windows.into_iter();
        for (icon, request) in loaded.icons.into_iter().zip(&mut requests) {
            if self.latest.get(&request.key) != Some(&request) {
                continue;
            }
            if let Some(reason) = loaded.retry.get(&request.key) {
                self.retries.schedule_lookup(request.key, now, *reason);
            } else {
                self.retries.entries.remove(&request.key);
            }
            icons.push(icon);
        }
        if !requests.as_slice().is_empty() {
            // A metadata refresh may already have queued a replacement for a deferred key.
            let deferred: HashSet<_> = requests
                .as_slice()
                .iter()
                .map(|request| request.key)
                .collect();
            self.pending.retain(|key| !deferred.contains(key));
            for request in requests.rev() {
                if self.latest.contains_key(&request.key) {
                    self.pending.push_front(request.key);
                }
            }
        }
        icons
    }

    fn next(&mut self, generation: SessionGeneration) -> Option<favicons::Request> {
        if self.draining || self.pending.is_empty() {
            return None;
        }
        let count = self.pending.len().min(favicons::BATCH_CAPACITY);
        let windows = self
            .pending
            .drain(..count)
            .map(|key| self.latest[&key].clone())
            .collect();
        Some(favicons::Request {
            generation,
            windows,
        })
    }
}

#[derive(Default)]
struct Retry {
    at: Option<Instant>,
    delay: Duration,
}

impl Retry {
    fn schedule_lookup(&mut self, now: Instant, reason: favicons::RetryReason) -> Instant {
        *self.at.get_or_insert_with(|| {
            self.delay = match reason {
                favicons::RetryReason::Read => {
                    (self.delay * 2).clamp(Duration::from_millis(500), Duration::from_secs(8))
                }
                favicons::RetryReason::Missing => {
                    (self.delay * 2).clamp(Duration::from_secs(2), Duration::from_secs(30))
                }
                favicons::RetryReason::Access => Duration::from_secs(60),
            };
            now + self.delay
        })
    }

    fn take_due(&mut self, now: Instant) -> bool {
        self.at.take_if(|at| *at <= now).is_some()
    }
}

struct Retries<K> {
    entries: HashMap<K, Retry>,
    next: Option<Instant>,
}

impl<K> Default for Retries<K> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            next: None,
        }
    }
}

impl<K: Eq + std::hash::Hash> Retries<K> {
    fn schedule_lookup(&mut self, key: K, now: Instant, reason: favicons::RetryReason) -> Instant {
        let at = self
            .entries
            .entry(key)
            .or_default()
            .schedule_lookup(now, reason);
        self.next = Some(self.next.map_or(at, |next| next.min(at)));
        at
    }

    fn take_due(&mut self, key: &K, now: Instant) -> bool {
        self.entries
            .get_mut(key)
            .is_some_and(|retry| retry.take_due(now))
    }

    fn retain(&mut self, keep: impl Fn(&K) -> bool) {
        self.entries.retain(|key, _| keep(key));
        self.next = self.entries.values().filter_map(|retry| retry.at).min();
    }
}

type DecodeRetries = Retries<PageId>;

impl DecodeRetries {
    fn schedule(&mut self, page: PageId, now: Instant) -> Instant {
        self.schedule_lookup(page, now, favicons::RetryReason::Read)
    }
}

#[derive(Default)]
struct Schedule {
    changed: bool,
    documents_at: Option<Instant>,
    pause_until: Option<Instant>,
    decode: DecodeRetries,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Due {
    documents: bool,
    icons: bool,
}

impl Schedule {
    fn due(&self, now: Instant, cache_retry: Option<Instant>) -> Due {
        let elapsed = |at| at <= now;
        Due {
            documents: self.pause_until.is_none_or(elapsed)
                && (self.changed || self.documents_at.is_some_and(elapsed)),
            icons: self.changed
                || cache_retry.is_some_and(elapsed)
                || self.decode.next.is_some_and(elapsed),
        }
    }
}

#[derive(PartialEq, Eq)]
enum CacheState {
    Idle,
    Loading,
    ProbeQueued,
    Probing,
}

pub struct BrowserIcons {
    reader: Reader,
    completed: Option<Document>,
    loaded: Option<favicons::Batch>,
    worker: favicons::Worker,
    cache: CacheState,
    generation: Option<SessionGeneration>,
    schedule: Schedule,
    batches: Batches,
}

impl BrowserIcons {
    pub fn start(events: SyncSender<Event>) -> Result<Self> {
        Ok(Self {
            reader: Reader::start(events.clone(), DocumentTarget::read),
            completed: None,
            loaded: None,
            worker: favicons::Worker::start(events)?,
            cache: CacheState::Idle,
            generation: None,
            schedule: Schedule::default(),
            batches: Batches::default(),
        })
    }

    pub fn changed(&mut self) {
        self.schedule.changed = true;
    }

    pub fn invalidate(&mut self) {
        self.reader.cancel();
        self.worker.cancel_batch();
        self.generation = None;
        self.loaded = None;
        self.batches = Batches::default();
        self.schedule = Schedule::default();
    }

    pub fn document(&mut self, document: Document) {
        // Apply after the event loop has refreshed any changed window metadata.
        self.completed = Some(document);
    }

    pub fn drained(&mut self, generation: SessionGeneration) {
        if self.generation == Some(generation) {
            self.batches.draining = false;
        }
    }

    pub fn request_access(&mut self) -> Result<()> {
        match self.cache {
            CacheState::Idle => {
                self.worker.submit(favicons::Job::Access)?;
                self.cache = CacheState::Probing;
            }
            CacheState::Loading => self.cache = CacheState::ProbeQueued,
            CacheState::ProbeQueued | CacheState::Probing => {}
        }
        Ok(())
    }

    pub fn retry(
        &mut self,
        ui: &Ui,
        generation: SessionGeneration,
        page_id: PageId,
        now: Instant,
    ) -> Option<Instant> {
        ui.accepts(generation)
            .then(|| self.schedule.decode.schedule(page_id, now))
    }

    pub fn loaded(&mut self, ui: &mut Ui, loaded: favicons::Loaded) -> Result<()> {
        let previous = std::mem::replace(&mut self.cache, CacheState::Idle);
        match loaded {
            favicons::Loaded::Access(available) => {
                ui.favicon_access(available)?;
                self.schedule.decode = DecodeRetries::default();
                self.batches.latest.clear();
                self.changed();
            }
            favicons::Loaded::Icons(batch) => {
                let generation = batch.request.generation;
                if !self.worker.batch_cancelled()
                    && ui.accepts(generation)
                    && self.generation == Some(generation)
                {
                    self.loaded = Some(batch);
                }
            }
            favicons::Loaded::Cancelled => {}
        }
        if previous == CacheState::ProbeQueued {
            self.request_access()?;
        }
        Ok(())
    }

    pub fn tick(
        &mut self,
        tracker: &mut Tracker,
        ui: &mut Ui,
        session: Option<&Session>,
        now: Instant,
    ) -> Result<()> {
        let session = session.filter(|_| ui.accepts(ui.generation()));
        let generation = session.map(|_| ui.generation());
        if generation != self.generation {
            self.invalidate();
            self.generation = generation;
            if let Some(session) = session {
                tracker.queue_browser_documents(session.scope_pid);
                self.changed();
            }
        }
        if let Some(Document { read, result }) = self.completed.take() {
            self.reader.active = None;
            if read.current(generation) {
                if tracker.finish_browser_document(read.target, result, now) {
                    self.changed();
                }
                self.schedule.pause_until = Some(now + Duration::from_millis(50));
                self.schedule.documents_at = self.schedule.pause_until;
            } else if generation.is_some() {
                self.schedule.documents_at = Some(now);
            }
        }
        let Some(session) = session else {
            return Ok(());
        };
        let due = self.schedule.due(now, self.batches.retries.next);
        if due.documents && self.reader.active.is_none() {
            let (target, due) = tracker.next_browser_document(now, session.scope_pid);
            if let Some(target) = target {
                self.reader.submit(ui.generation(), target)?;
                self.schedule.documents_at = None;
            } else {
                self.schedule.documents_at = due;
            }
        }
        if due.icons {
            // Control messages overtake queued icons, including those from an older page.
            ui.pages(&self.refresh(tracker, session, now))?;
        }
        if let Some(loaded) = self.loaded.take() {
            let icons = self.batches.accept(loaded, now);
            if !icons.is_empty() {
                ui.favicons(ui.generation(), icons)?;
                self.batches.draining = true;
            }
        }
        if self.cache == CacheState::Idle
            && let Some(request) = self.batches.next(ui.generation())
        {
            self.worker.submit(favicons::Job::Icons(request))?;
            self.cache = CacheState::Loading;
        }
        Ok(())
    }

    fn refresh(&mut self, tracker: &Tracker, session: &Session, now: Instant) -> Vec<PageBinding> {
        let mut windows = Vec::new();
        for entry in &session.entries {
            if let Some(app) = tracker.apps.get(&entry.pid)
                && let Some(browser) = app.info.browser
                && let Some(id) = entry.window_id
                && let Some(window) = app
                    .windows
                    .by_key(crate::model::WindowKey { pid: entry.pid, id })
            {
                windows.push(favicons::WindowRequest {
                    key: window.key,
                    browser,
                    page_id: window.page_id,
                    url: window.document_url.clone(),
                    url_pending: window.document_url_pending(),
                });
            }
        }
        self.schedule.changed = false;
        self.batches.update(windows, &mut self.schedule.decode, now)
    }
}

#[cfg(test)]
#[path = "../../tests/src/browser_icons.rs"]
mod tests;

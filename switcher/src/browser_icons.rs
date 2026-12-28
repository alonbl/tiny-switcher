use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};

use crate::model::WindowKey;
use crate::{Event, favicons, model::Session, native::Tracker, ui::Ui};

#[derive(Default)]
struct Batches {
    latest: HashMap<WindowKey, favicons::WindowRequest>,
    pending: VecDeque<WindowKey>,
    draining: bool,
}

impl Batches {
    fn update(&mut self, windows: Vec<favicons::WindowRequest>, reload: bool) {
        let mut queued: HashSet<_> = self.pending.iter().copied().collect();
        let mut latest = HashMap::with_capacity(windows.len());
        for window in windows {
            if (reload || self.latest.get(&window.key) != Some(&window))
                && queued.insert(window.key)
            {
                self.pending.push_back(window.key);
            }
            latest.insert(window.key, window);
        }
        self.pending.retain(|key| latest.contains_key(key));
        self.latest = latest;
    }

    fn next(&mut self, generation: u64) -> Option<favicons::Request> {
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
struct Schedule {
    changed: bool,
    documents_at: Option<Instant>,
    reload_at: Option<Instant>,
    retry_delay: Duration,
}

impl Schedule {
    fn retry(&mut self, now: Instant) -> Instant {
        *self.reload_at.get_or_insert_with(|| {
            self.retry_delay =
                (self.retry_delay * 2).clamp(Duration::from_millis(500), Duration::from_secs(8));
            now + self.retry_delay
        })
    }

    fn due(&self, now: Instant) -> bool {
        self.changed
            || self.documents_at.is_some_and(|at| at <= now)
            || self.reload_at.is_some_and(|at| at <= now)
    }
}

pub struct BrowserIcons {
    worker: favicons::Worker,
    access_pending: bool,
    busy: bool,
    generation: Option<u64>,
    schedule: Schedule,
    batches: Batches,
}

impl BrowserIcons {
    pub fn start(events: SyncSender<Event>) -> Result<Self> {
        Ok(Self {
            worker: favicons::Worker::start(events)?,
            access_pending: false,
            busy: false,
            generation: None,
            schedule: Schedule::default(),
            batches: Batches::default(),
        })
    }

    pub fn changed(&mut self) {
        self.schedule.changed = true;
    }

    pub fn drained(&mut self, generation: u64) {
        if self.generation == Some(generation) {
            self.batches.draining = false;
        }
    }

    pub fn request_access(&mut self) -> Result<()> {
        self.access_pending = true;
        self.submit_access()
    }

    fn submit_access(&mut self) -> Result<()> {
        if self.access_pending && !self.busy {
            self.busy = self.worker.submit(favicons::Request {
                generation: 0,
                windows: Vec::new(),
            })?;
            self.access_pending = !self.busy;
        }
        Ok(())
    }

    pub fn retry(&mut self, ui: &Ui, generation: u64, now: Instant) -> Option<Instant> {
        ui.accepts(generation).then(|| self.schedule.retry(now))
    }

    pub fn loaded(&mut self, ui: &mut Ui, loaded: favicons::Loaded) -> Result<()> {
        self.busy = false;
        let generation = loaded.request.generation;
        if generation == 0 {
            ui.favicon_access(loaded.cache_available)?;
            self.schedule.retry_delay = Duration::ZERO;
            self.schedule.reload_at = None;
            self.batches.latest.clear();
            self.changed();
        } else if ui.accepts(generation) && self.generation == Some(generation) {
            ui.favicons(generation, loaded.icons)?;
            self.batches.draining = true;
            if loaded.retry {
                self.retry(ui, generation, Instant::now());
            }
        }
        self.submit_access()
    }

    pub fn tick(
        &mut self,
        tracker: &mut Tracker,
        ui: &Ui,
        session: Option<&Session>,
        now: Instant,
    ) -> Result<()> {
        let session = session.filter(|_| ui.accepts(ui.generation()));
        let generation = session.map(|_| ui.generation());
        if generation != self.generation {
            self.generation = generation;
            self.batches = Batches::default();
            self.schedule = Schedule::default();
            if let Some(session) = session {
                tracker.queue_browser_documents(session.scope_pid);
                self.changed();
            }
        }
        let Some(session) = session else {
            return Ok(());
        };
        if self.busy {
            return Ok(());
        }
        if self.schedule.due(now) {
            self.refresh(tracker, session, now);
        }
        if let Some(request) = self.batches.next(ui.generation()) {
            ensure!(
                self.worker.submit(request)?,
                "Unexpected outstanding favicon job"
            );
            self.busy = true;
        }
        Ok(())
    }

    fn refresh(&mut self, tracker: &mut Tracker, session: &Session, now: Instant) {
        if self.schedule.changed || self.schedule.documents_at.is_some_and(|due| now >= due) {
            self.schedule.documents_at = tracker.retry_browser_document(now, session.scope_pid);
        }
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
        let reload = self.schedule.reload_at.is_some_and(|due| now >= due);
        if reload || windows.is_empty() {
            self.schedule.reload_at = None;
        }
        if windows.is_empty() {
            self.schedule.retry_delay = Duration::ZERO;
        }
        self.batches.update(windows, reload);
    }
}

#[cfg(test)]
#[path = "../../tests/src/browser_icons.rs"]
mod tests;

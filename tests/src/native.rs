use super::super::*;
use super::super::{
    document_tracking::next_document,
    scheduler::{ReadLane, Work},
    window_cache::{RefreshOutcome, replace_window, retain_live_window},
};
use super::{AppStage, EnumerationReason};
use crate::model::{CurrentEntry, CycleDirection};
use crate::model::{Entry, History, Mode, Session};
use crate::native::{
    Browser, OwnedCf, PageNode, Permission, Permissions, classify_focus, find_page_url,
    next_revision,
};
use crate::{
    discovery,
    native::{DocumentTarget, WindowElements},
};
use accessibility_sys::*;
use anyhow::bail;
use std::time::Duration;

impl crate::native::ActivationRead {
    pub(crate) fn fixture_retain_element(&mut self) {
        self.window = Some(Element::application(std::process::id() as i32).unwrap());
    }

    pub(crate) fn has_retained_element(&self) -> bool {
        self.window.is_some()
    }
}

fn merge_windows(cached: &mut WindowCache, updates: Vec<Window>) {
    for update in updates {
        cached.adopt_window(update);
    }
}

impl TrackedApp {
    fn adopt(&mut self, windows: Vec<Window>) {
        merge_windows(&mut self.windows, windows);
    }
}

impl Tracker {
    pub(crate) fn fixture_many_apps(&mut self, pids: std::ops::Range<i32>) {
        for pid in pids {
            let mut app = tracked_app();
            app.info.pid = pid;
            self.apps.insert(pid, app);
        }
    }

    pub(crate) fn fixture_windowless(&mut self, pid: i32, candidate: Option<u32>) {
        let mut app = tracked_app();
        app.info.pid = pid;
        app.windows_readable = true;
        self.apps.insert(pid, app);
        self.fixture_inventory(pid, candidate);
    }

    pub(crate) fn fixture_inventory(&mut self, pid: i32, candidate: Option<u32>) {
        let mut inventory = Inventory::default();
        if let Some(id) = candidate {
            inventory.candidates.insert(pid, HashSet::from([id]));
        }
        self.replace_inventory(inventory);
    }

    pub(crate) fn fixture_close_source(&mut self, key: WindowKey) {
        let mut app = tracked_app();
        app.info.pid = key.pid;
        let mut window = cached_window(key.id, "Closing");
        window.key = key;
        app.adopt(vec![window]);
        self.apps.insert(key.pid, app);
    }

    pub(crate) fn fixture_finish_enumeration(&mut self, pid: i32, complete: bool) {
        assert_eq!(self.applications.pop_front(), Some(pid));
        let task = self.apps.get_mut(&pid).unwrap().task.as_mut().unwrap();
        task.stage = AppStage::Enumerate;
        task.cursor = WindowElements::Done(complete);
        self.step_app(pid, Instant::now());
    }

    pub(crate) fn fixture_priority(&self) -> Option<i32> {
        self.startup_priority
    }

    pub(crate) fn fixture_initializing(&mut self) {
        let app = tracked_app();
        let pid = app.info.pid;
        self.apps.insert(pid, app);
        self.queue_app(pid, EnumerationReason::Periodic);
    }

    pub(crate) fn fixture_close_window(&mut self, key: WindowKey) {
        self.refresh_changed_window(key, Change::State, Instant::now(), Ok(None));
    }

    pub(crate) fn fixture_windows(&mut self) {
        let mut app = tracked_app();
        self.cancel_app_tasks(&HashSet::from([app.info.pid]));
        app.initializing = false;
        app.adopt(vec![cached_window(10, "A"), cached_window(20, "B")]);
        self.apps.insert(app.info.pid, app);
    }
}

fn tracked_app() -> TrackedApp {
    TrackedApp::new(AppInfo {
        pid: std::process::id() as i32,
        name: "Fixture".into(),
        hidden: false,
        browser: None,
    })
}

fn cache(windows: Vec<Window>) -> WindowCache {
    let mut cached = WindowCache::default();
    merge_windows(&mut cached, windows);
    cached
}

fn retain_live_windows(
    cached: &mut WindowCache,
    recovering: bool,
    mut check: impl FnMut(&mut Window) -> Result<bool>,
) -> Vec<WindowKey> {
    let keys: Vec<_> = cached.iter().map(|w| w.key).collect();
    keys.into_iter()
        .filter(|&key| {
            retain_live_window(cached, key, recovering, &mut check) == RefreshOutcome::Closed
        })
        .collect()
}

fn retry_document<'a>(
    windows: impl Iterator<Item = &'a mut Window>,
    now: Instant,
    read: impl FnOnce(&Window) -> Result<Option<String>>,
) {
    if let (Some(window), _) = next_document(windows, now) {
        let result = read(window);
        window.update_document(result, now);
    }
}

fn cached_window(id: u32, title: &str) -> Window {
    let pid = std::process::id() as i32;
    Window {
        key: WindowKey { pid, id },
        title: title.into(),
        title_available: true,
        title_failed: false,
        standard: true,
        minimized: false,
        fullscreen: None,
        document_url: None,
        page_id: None,
        document_revision: crate::model::DocumentRevision(next_revision()),
        remote_id: None,
        document_retry_at: None,
        // This test exercises cache reconciliation, not AX operations on the element.
        element: Element::application(pid).unwrap(),
        subscriptions: None,
    }
}

#[path = "native/activation.rs"]
mod activation;

#[path = "native/documents.rs"]
mod documents;

#[path = "native/enumeration.rs"]
mod enumeration;

#[path = "native/scheduling.rs"]
mod scheduling;

#[path = "native/windows.rs"]
mod windows;

use super::{
    AppInfo, DocumentTarget, Element, Window,
    applications::apps,
    inventory::{Inventory, inventory},
    observers::{self, Change, Observer, observer},
    window, windows,
};
use crate::{discovery, model::WindowKey};
use anyhow::{Context, Result, ensure};
use core_foundation_sys::base::CFEqual;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct WindowCache {
    items: Vec<Window>,
    positions: HashMap<WindowKey, usize>,
}

impl std::ops::Deref for WindowCache {
    type Target = [Window];

    fn deref(&self) -> &[Window] {
        &self.items
    }
}

impl<'a> IntoIterator for &'a WindowCache {
    type Item = &'a Window;
    type IntoIter = std::slice::Iter<'a, Window>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl WindowCache {
    pub fn by_key(&self, key: WindowKey) -> Option<&Window> {
        self.items.get(*self.positions.get(&key)?)
    }

    fn by_key_mut(&mut self, key: WindowKey) -> Option<&mut Window> {
        self.items.get_mut(*self.positions.get(&key)?)
    }

    fn remove(&mut self, key: WindowKey) {
        if let Some(index) = self.positions.remove(&key) {
            self.items.swap_remove(index);
            if let Some(moved) = self.items.get(index) {
                self.positions.insert(moved.key, index);
            }
        }
    }
}

fn replace_window(existing: &mut Window, mut update: Window, change: Change) -> bool {
    if !update.title_available && existing.title_available {
        update.title.clone_from(&existing.title);
        update.title_available = true;
    }
    update.remote_id = update.remote_id.or(existing.remote_id);
    let same_handle =
        unsafe { CFEqual(existing.element.raw().cast(), update.element.raw().cast()) } != 0;
    if same_handle {
        update.subscriptions = existing.subscriptions.take();
    }
    let invalidate = change == Change::Document || !same_handle || update.title != existing.title;
    if !invalidate {
        update.document_revision = existing.document_revision;
        update.document_url = existing.document_url.take();
        update.page_id = existing.page_id;
        update.document_retry_at = existing.document_retry_at;
    } else if update.document_retry_at.is_some() && update.title == existing.title {
        update.document_url.clone_from(&existing.document_url);
        update.page_id = existing.page_id;
        if existing.document_retry_at.is_some() {
            update.document_retry_at = existing.document_retry_at;
        }
    }
    *existing = update;
    invalidate
}

fn merge_windows(cached: &mut WindowCache, updates: Vec<Window>) {
    for update in updates {
        if let Some(existing) = cached.by_key_mut(update.key) {
            replace_window(existing, update, Change::Document);
        } else {
            cached.positions.insert(update.key, cached.items.len());
            cached.items.push(update);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RefreshOutcome {
    Missing,
    Live,
    Closed,
    Retired,
    Failed,
}

fn retain_live_window(
    cached: &mut WindowCache,
    key: WindowKey,
    recovering: bool,
    check: impl FnOnce(&mut Window) -> Result<bool>,
) -> RefreshOutcome {
    let Some(window) = cached.by_key_mut(key) else {
        return RefreshOutcome::Missing;
    };
    match check(window) {
        Ok(true) => RefreshOutcome::Live,
        Ok(false) => {
            cached.remove(key);
            if recovering {
                eprintln!(
                    "tiny-switcher: invalidated AX handle for {key:?}; closure unconfirmed after workspace change"
                );
                RefreshOutcome::Retired
            } else {
                RefreshOutcome::Closed
            }
        }
        Err(error) => {
            eprintln!("tiny-switcher: cannot confirm closure of {key:?}: {error:#}");
            RefreshOutcome::Failed
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Live,
    Subscriptions,
    Minimized,
    Fullscreen,
}

enum Work {
    Sweep(WindowKey, Check),
    Metadata(WindowKey, Change),
    Adopt(WindowKey),
}

pub struct TrackedApp {
    pub info: AppInfo,
    pub windows: WindowCache,
    app: Option<Element>,
    windows_readable: bool,
    observer: Option<Observer>,
    retry_at: Option<Instant>,
}

struct Adoption {
    element_id: u64,
    attempts_left: u8,
    due: Instant,
}

#[derive(Default)]
pub struct Tracker {
    pub apps: HashMap<i32, TrackedApp>,
    inventory: Inventory,
    recovering: bool,
    closed_windows: HashSet<WindowKey>,
    reconciliation: VecDeque<(WindowKey, Check)>,
    metadata_retries: HashMap<WindowKey, (Instant, Change)>,
    adoptions: HashMap<WindowKey, Adoption>,
    next_lane: usize,
}

impl Tracker {
    pub fn queue_focused(&self, pid: i32, id: Option<u32>) -> bool {
        let Some(id) = id else { return false };
        let key = WindowKey { pid, id };
        if self
            .apps
            .get(&pid)
            .and_then(|app| app.windows.by_key(key))
            .is_none()
        {
            return false;
        }
        observers::queue_changed(key, Change::Document);
        true
    }

    pub fn queue_browser_documents(&mut self, scope: Option<i32>) {
        let now = Instant::now();
        for app in self
            .apps
            .values_mut()
            .filter(|app| app.info.browser.is_some() && scope.is_none_or(|pid| pid == app.info.pid))
        {
            for window in &mut app.windows.items {
                window.document_retry_at.get_or_insert(now);
            }
        }
    }

    pub fn next_browser_document(
        &mut self,
        now: Instant,
        scope: Option<i32>,
    ) -> (Option<DocumentTarget>, Option<Instant>) {
        let (window, due) = next_document(
            self.apps
                .values_mut()
                .filter(|app| {
                    app.info.browser.is_some() && scope.is_none_or(|pid| pid == app.info.pid)
                })
                .flat_map(|app| &mut app.windows.items),
            now,
        );
        let target = window.map(|window| (window.key, window.document_revision, window.remote_id));
        (
            target.and_then(|(key, revision, remote_id)| {
                Some(DocumentTarget {
                    key,
                    revision,
                    remote_id,
                    browser: self.apps.get(&key.pid)?.info.browser?,
                })
            }),
            due,
        )
    }

    pub fn finish_browser_document(
        &mut self,
        target: DocumentTarget,
        result: Result<Option<String>>,
        now: Instant,
    ) -> bool {
        if let Some(app) = self.apps.get_mut(&target.key.pid)
            && app.info.browser == Some(target.browser)
            && let Some(window) = app.windows.by_key_mut(target.key)
        {
            return window.finish_document(target, result, now);
        }
        false
    }

    pub fn synchronize(&mut self) -> Result<Vec<i32>> {
        self.inventory = inventory()?;
        let infos = apps()?;
        let removed = self
            .apps
            .keys()
            .filter(|pid| !infos.iter().any(|a| a.pid == **pid))
            .copied()
            .collect::<Vec<_>>();
        for pid in &removed {
            self.apps.remove(pid);
        }
        for info in infos {
            let tracked = self
                .apps
                .entry(info.pid)
                .or_insert_with(|| TrackedApp::new(info.clone()));
            tracked.info = info;
            if let Err(error) =
                tracked.initialize(Instant::now(), Element::application, observer, windows)
            {
                eprintln!(
                    "tiny-switcher: {}: {error:#}; will retry",
                    tracked.info.name
                );
            }
        }
        self.closed_windows.retain(|key| {
            self.inventory.live.contains(key)
                && self
                    .apps
                    .get(&key.pid)
                    .is_some_and(|app| app.windows.by_key(*key).is_none())
        });
        self.adoptions.retain(|key, _| {
            self.apps.contains_key(&key.pid)
                && self.inventory.live.contains(key)
                && !self.closed_windows.contains(key)
        });
        if self.reconciliation.is_empty() {
            self.reconciliation = self
                .apps
                .values()
                .flat_map(|app| app.windows.iter().map(|window| (window.key, Check::Live)))
                .collect();
        }
        Ok(removed)
    }

    pub fn reconcile(&mut self) -> bool {
        let deadline = Instant::now() + Duration::from_millis(10);
        let mut changed = false;
        while Instant::now() < deadline {
            let now = Instant::now();
            let Some(work) = self.next_work(now) else {
                break;
            };
            match work {
                Work::Sweep(key, stage) => {
                    if let Some(next) = self.check_window(key, stage) {
                        self.reconciliation.push_front((key, next));
                    }
                }
                Work::Metadata(key, change) => {
                    changed |= self.refresh_changed_window(key, change, now, |cached, info| {
                        if !cached.is_live()? {
                            return Ok(None);
                        }
                        window(cached.element.clone(), info).map(Some)
                    });
                }
                Work::Adopt(key) => changed |= self.adopt_discovered(key, now, read_discovered),
            }
        }
        if self.reconciliation.is_empty() {
            self.recovering = false;
        }
        changed
    }

    fn next_work(&mut self, now: Instant) -> Option<Work> {
        // Advance before dispatch: one slow operation can consume the whole slice.
        const LANES: usize = 4;
        for _ in 0..LANES {
            let lane = self.next_lane;
            self.next_lane = (lane + 1) % LANES;
            let work = match lane {
                0 => self
                    .reconciliation
                    .pop_front()
                    .map(|(key, stage)| Work::Sweep(key, stage)),
                1 => observers::next_changed().map(|(key, change)| Work::Metadata(key, change)),
                2 => self
                    .due_metadata(now)
                    .map(|(key, change)| Work::Metadata(key, change)),
                _ => self.next_adoption(now).map(Work::Adopt),
            };
            if work.is_some() {
                return work;
            }
        }
        None
    }

    fn check_window(&mut self, key: WindowKey, stage: Check) -> Option<Check> {
        let app = self.apps.get_mut(&key.pid)?;
        if stage == Check::Live {
            let outcome = retain_live_window(&mut app.windows, key, self.recovering, |window| {
                window.is_live()
            });
            if outcome == RefreshOutcome::Closed {
                self.closed_windows.insert(key);
            }
            return (outcome == RefreshOutcome::Live).then_some(Check::Subscriptions);
        }
        let window = app.windows.by_key_mut(key)?;
        match stage {
            Check::Subscriptions => {
                if let Some(observer) = &app.observer {
                    observer.retry_window(window);
                }
                Some(Check::Minimized)
            }
            Check::Minimized => {
                match window.element.flag("AXMinimized") {
                    Ok(value) => window.minimized = value,
                    Err(error) => {
                        eprintln!("tiny-switcher: minimized state for {key:?}: {error:#}")
                    }
                }
                Some(Check::Fullscreen)
            }
            Check::Fullscreen => {
                window.refresh_fullscreen();
                None
            }
            Check::Live => unreachable!(),
        }
    }

    fn refresh_changed_window(
        &mut self,
        key: WindowKey,
        mut change: Change,
        now: Instant,
        read: impl FnOnce(&Window, &AppInfo) -> Result<Option<Window>>,
    ) -> bool {
        let mut changed = false;
        if let Some((_, Change::Document)) = self.metadata_retries.remove(&key) {
            change = Change::Document;
        }
        let Some(app) = self.apps.get_mut(&key.pid) else {
            return false;
        };
        let outcome = retain_live_window(&mut app.windows, key, self.recovering, |cached| {
            let Some(update) = read(cached, &app.info)? else {
                return Ok(false);
            };
            ensure!(update.key == key, "Changed AX window identity");
            if replace_window(cached, update, change) {
                change = Change::Document;
            }
            Ok(true)
        });
        match outcome {
            RefreshOutcome::Failed => {
                self.metadata_retries
                    .insert(key, (now + Duration::from_secs(2), change));
            }
            RefreshOutcome::Missing => {}
            RefreshOutcome::Closed | RefreshOutcome::Retired | RefreshOutcome::Live => {
                if outcome == RefreshOutcome::Closed {
                    self.closed_windows.insert(key);
                }
                changed |= app.info.browser.is_some()
                    && (change == Change::Document || outcome != RefreshOutcome::Live);
            }
        }
        changed
    }

    fn due_metadata(&self, now: Instant) -> Option<(WindowKey, Change)> {
        self.metadata_retries
            .iter()
            .filter(|(_, (due, _))| *due <= now)
            .min_by_key(|(_, (due, _))| *due)
            .map(|(key, (_, change))| (*key, *change))
    }

    pub fn is_reconciling(&self) -> bool {
        !self.reconciliation.is_empty()
    }

    pub fn reconciling_pid(&self, pid: i32) -> bool {
        self.reconciliation.iter().any(|(key, _)| key.pid == pid)
    }

    pub fn prioritize_close(&mut self, pid: i32) {
        self.reconciliation.retain(|(key, _)| key.pid != pid);
        if let Some(app) = self.apps.get(&pid) {
            for window in &app.windows {
                self.reconciliation.push_front((window.key, Check::Live));
            }
        }
    }

    pub fn refresh_after_close(&mut self, pid: i32) -> Result<()> {
        self.refresh(pid)?;
        self.inventory = inventory()?;
        Ok(())
    }

    pub fn resume(&mut self) {
        observers::reset_changes();
        self.metadata_retries.clear();
        self.adoptions.clear();
        for app in self.apps.values_mut() {
            if app.retry_at.is_some() {
                app.retry_at = Some(Instant::now());
            }
            for window in &mut app.windows.items {
                window.subscriptions = None;
            }
        }
        self.closed_windows.clear();
        self.reconciliation.clear();
        self.recovering = true;
    }

    pub fn app_windows_closed(&self, pid: i32) -> bool {
        self.apps.get(&pid).is_some_and(|app| {
            confirmed_windowless(
                &app.windows,
                app.windows_readable,
                pid,
                self.inventory.candidates.get(&pid),
                &self.closed_windows,
            )
        })
    }

    pub fn discovery_targets(&self) -> Vec<discovery::Target> {
        self.apps
            .values()
            .filter_map(|app| {
                let ids: HashSet<_> = self
                    .inventory
                    .candidates
                    .get(&app.info.pid)?
                    .iter()
                    .copied()
                    .filter(|id| {
                        let key = WindowKey {
                            pid: app.info.pid,
                            id: *id,
                        };
                        !self.closed_windows.contains(&key) && !self.adoptions.contains_key(&key)
                    })
                    .filter(|id| {
                        app.windows
                            .by_key(WindowKey {
                                pid: app.info.pid,
                                id: *id,
                            })
                            .is_none()
                    })
                    .collect();
                (!ids.is_empty()).then_some(discovery::Target {
                    pid: app.info.pid,
                    ids,
                })
            })
            .collect()
    }

    pub fn live_windows(&self) -> HashSet<WindowKey> {
        self.inventory
            .live
            .difference(&self.closed_windows)
            .copied()
            .chain(
                self.apps
                    .values()
                    .flat_map(|app| app.windows.iter().map(|window| window.key)),
            )
            .collect()
    }

    pub fn discovered(&mut self, remote: discovery::RemoteWindow) -> Result<()> {
        let key = WindowKey {
            pid: remote.pid,
            id: remote.id,
        };
        if !self.can_adopt(key) || self.adoptions.contains_key(&key) {
            return Ok(());
        }
        ensure!(self.adoptions.len() < 1024, "AX adoption queue full");
        self.adoptions.insert(
            key,
            Adoption {
                element_id: remote.element_id,
                attempts_left: 3,
                due: Instant::now(),
            },
        );
        Ok(())
    }

    fn can_adopt(&self, key: WindowKey) -> bool {
        self.inventory.live.contains(&key)
            && !self.closed_windows.contains(&key)
            && self
                .apps
                .get(&key.pid)
                .is_some_and(|app| app.windows.by_key(key).is_none())
    }

    fn next_adoption(&self, now: Instant) -> Option<WindowKey> {
        self.adoptions
            .iter()
            .filter(|(_, item)| item.due <= now)
            .min_by_key(|(_, item)| item.due)
            .map(|(key, _)| *key)
    }

    fn adopt_discovered(
        &mut self,
        key: WindowKey,
        now: Instant,
        read: impl FnOnce(WindowKey, u64, &AppInfo) -> Result<Window>,
    ) -> bool {
        let Some(mut item) = self.adoptions.remove(&key) else {
            return false;
        };
        if !self.can_adopt(key) {
            return false;
        }
        let Some(app) = self.apps.get_mut(&key.pid) else {
            return false;
        };
        match read(key, item.element_id, &app.info) {
            Ok(mut window) => {
                window.remote_id = Some(item.element_id);
                app.adopt(vec![window]);
                app.info.browser.is_some()
            }
            Err(error) => {
                item.attempts_left -= 1;
                eprintln!(
                    "tiny-switcher: adopting {key:?}: {error:#}; {} attempts remaining",
                    item.attempts_left
                );
                if item.attempts_left > 0 {
                    item.due = now + Duration::from_secs(2);
                    self.adoptions.insert(key, item);
                }
                false
            }
        }
    }

    pub fn refresh(&mut self, pid: i32) -> Result<()> {
        if let Some(app) = self.apps.get_mut(&pid) {
            app.refresh()?;
        }
        Ok(())
    }

    pub fn focus(&self, key: WindowKey) -> Result<()> {
        self.window(key)?.focus()
    }

    pub fn close(&self, key: WindowKey) -> Result<()> {
        self.window(key)?.close()
    }

    fn window(&self, key: WindowKey) -> Result<&Window> {
        self.apps
            .get(&key.pid)
            .and_then(|a| a.windows.by_key(key))
            .with_context(|| format!("Selected window {} has closed", key.id))
    }
}

fn read_discovered(key: WindowKey, element_id: u64, info: &AppInfo) -> Result<Window> {
    let element =
        Element::remote(key.pid, element_id, 0.2)?.context("Discovered AX element disappeared")?;
    ensure!(
        element.text("AXRole")? == "AXWindow",
        "Discovered element is not a window root"
    );
    let update = window(element, info)?;
    ensure!(update.key == key, "Discovered AX identity changed");
    Ok(update)
}

fn next_document<'a>(
    windows: impl Iterator<Item = &'a mut Window>,
    now: Instant,
) -> (Option<&'a mut Window>, Option<Instant>) {
    let mut earliest = None;
    let window = windows
        .filter(|window| {
            let Some(due) = window.document_retry_at else {
                return false;
            };
            earliest = Some(earliest.map_or(due, |at: Instant| at.min(due)));
            due <= now
        })
        .min_by_key(|window| (window.document_url.is_some(), window.document_retry_at));
    (window, earliest)
}

impl TrackedApp {
    fn new(info: AppInfo) -> Self {
        Self {
            info,
            windows: WindowCache::default(),
            app: None,
            windows_readable: false,
            observer: None,
            retry_at: None,
        }
    }

    fn initialize(
        &mut self,
        now: Instant,
        application: impl FnOnce(i32) -> Result<Element>,
        observe: impl FnOnce(i32, &Element, bool) -> Result<Observer>,
        enumerate: impl FnOnce(&Element, &AppInfo) -> Result<super::Enumeration>,
    ) -> Result<()> {
        let pid = self.info.pid;
        if let (Some(observer), Some(app)) = (&mut self.observer, &self.app) {
            observer.retry(pid, app);
            if self.windows_readable {
                return Ok(());
            }
        }
        if self.retry_at.is_some_and(|due| now < due) {
            return Ok(());
        }
        let retrying = self.retry_at.is_some();
        self.retry_at = Some(now + Duration::from_secs(2));
        if self.app.is_none() {
            self.app = Some(application(pid)?);
        }
        let app = self.app.as_ref().context("Missing AX application")?;
        if self.observer.is_none() {
            match observe(pid, app, retrying) {
                Ok(observer) => self.observer = Some(observer),
                Err(error) => {
                    eprintln!("tiny-switcher: PID {pid}: {error:#}; will retry");
                    if self.windows_readable {
                        return Ok(());
                    }
                }
            }
        }
        let result = enumerate(app, &self.info);
        self.apply_enumeration(result)?;
        if self.observer.is_some() && self.windows_readable {
            self.retry_at = None;
        }
        Ok(())
    }

    fn refresh(&mut self) -> Result<()> {
        let app = self.app.as_ref().context("AX application unavailable")?;
        let result = windows(app, &self.info);
        self.apply_enumeration(result)
    }

    fn apply_enumeration(&mut self, result: Result<super::Enumeration>) -> Result<()> {
        self.windows_readable = result.as_ref().is_ok_and(|list| list.complete);
        self.adopt(result?.items);
        Ok(())
    }

    fn adopt(&mut self, windows: Vec<Window>) {
        let first_new = self.windows.len();
        merge_windows(&mut self.windows, windows);
        if let Some(observer) = &self.observer {
            for window in &mut self.windows.items[first_new..] {
                observer.retry_window(window);
            }
        }
    }
}

fn confirmed_windowless(
    windows: &[Window],
    readable: bool,
    pid: i32,
    candidates: Option<&HashSet<u32>>,
    closed: &HashSet<WindowKey>,
) -> bool {
    readable
        && windows.is_empty()
        && candidates
            .into_iter()
            .flatten()
            .all(|id| closed.contains(&WindowKey { pid, id: *id }))
}

#[cfg(test)]
#[path = "../../../tests/src/native.rs"]
mod tests;

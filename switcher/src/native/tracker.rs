use super::{
    AppInfo, DocumentTarget, Element, Window, WindowElements, WindowRead,
    applications::apps,
    inventory::{Inventory, inventory},
    observers::{self, Change, Observer, observer},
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
    fn adopt_window(&mut self, update: Window) -> Delta {
        if let Some(existing) = self.by_key_mut(update.key) {
            return replace_window(existing, update, Change::Revalidate);
        }
        self.positions.insert(update.key, self.items.len());
        self.items.push(update);
        Delta {
            visible: true,
            document: true,
        }
    }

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

struct Delta {
    visible: bool,
    document: bool,
}

fn replace_window(existing: &mut Window, mut update: Window, change: Change) -> Delta {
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
    let invalidate = change == Change::Document
        || !same_handle
        || update.title != existing.title
        || (change == Change::Revalidate && existing.document_retry_at.is_none());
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
    let visible = update.title != existing.title
        || update.minimized != existing.minimized
        || update.fullscreen != existing.fullscreen;
    *existing = update;
    Delta {
        visible,
        document: invalidate,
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
    SubscribeNew,
    Subscriptions,
    Minimized,
    Fullscreen,
}

enum Work {
    Sweep(WindowKey, Check),
    Metadata(WindowKey, Change, ReadLane),
    Adopt(WindowKey),
    Application(i32),
    Resume(ReadLane),
}

#[derive(Clone, Copy)]
enum ReadLane {
    Notification,
    Retry,
    Discovery,
}

enum Source {
    Metadata(WindowKey, Change),
    Discovery(WindowKey),
}

impl Source {
    fn pid(&self) -> i32 {
        match self {
            Self::Metadata(key, _) | Self::Discovery(key) => key.pid,
        }
    }
}

pub struct TrackedApp {
    pub info: AppInfo,
    pub windows: WindowCache,
    app: Option<Element>,
    initializing: bool,
    windows_readable: bool,
    observer: Option<Observer>,
    retry_at: Option<Instant>,
    task: Option<AppTask>,
}

#[derive(Default)]
enum AppStage {
    #[default]
    Start,
    Observer,
    Subscriptions,
    Focus,
    FocusId(Element),
    Enumerate,
}

#[derive(Default)]
struct AppTask {
    stage: AppStage,
    part_of_sweep: bool,
    reason: EnumerationReason,
    repeat: Option<EnumerationReason>,
    retrying: bool,
    cursor: WindowElements,
    reading: Option<WindowRead>,
    seen: HashSet<WindowKey>,
    failed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum EnumerationReason {
    #[default]
    Periodic,
    Notification,
    Recovery,
    CloseConfirmation,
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
    // One delayed rescan per unresolved surface; None means its retries also failed.
    rescans: HashMap<WindowKey, Option<Instant>>,
    next_lane: usize,
    reads: [Option<(Source, WindowRead)>; 3],
    applications: VecDeque<i32>,
    startup_priority: Option<i32>,
    revision: u64,
}

impl Tracker {
    pub fn revision(&self) -> u64 {
        self.revision
    }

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
        observers::queue_changed(key, Change::Revalidate);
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
        self.replace_inventory(inventory()?);
        let infos = apps()?;
        let removed = self
            .apps
            .keys()
            .filter(|pid| !infos.iter().any(|a| a.pid == **pid))
            .copied()
            .collect::<Vec<_>>();
        for pid in &removed {
            self.remove_app(*pid);
        }
        for info in infos {
            let pid = info.pid;
            self.revision += u64::from(self.apps.get(&pid).is_none_or(|app| app.info != info));
            let tracked = self
                .apps
                .entry(info.pid)
                .or_insert_with(|| TrackedApp::new(info.clone()));
            tracked.info = info;
            self.queue_app(pid, EnumerationReason::Periodic);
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
        self.rescans.retain(|key, _| {
            self.inventory.live.contains(key)
                && !self.closed_windows.contains(key)
                && self
                    .apps
                    .get(&key.pid)
                    .is_some_and(|app| app.windows.by_key(*key).is_none())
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

    fn replace_inventory(&mut self, inventory: Inventory) {
        if self.apps.iter().any(|(&pid, app)| {
            app.windows.is_empty()
                && self.app_windows_closed(pid)
                    != confirmed_windowless(
                        &app.windows,
                        app.windows_readable,
                        pid,
                        inventory.candidates.get(&pid),
                        &self.closed_windows,
                    )
        }) {
            self.revision += 1;
        }
        self.inventory = inventory;
    }

    pub fn remove_app(&mut self, pid: i32) {
        self.cancel_app_task(pid);
        self.revision += u64::from(self.apps.remove(&pid).is_some());
        self.reconciliation.retain(|(key, _)| key.pid != pid);
        self.metadata_retries.retain(|key, _| key.pid != pid);
        self.adoptions.retain(|key, _| key.pid != pid);
        self.rescans.retain(|key, _| key.pid != pid);
        self.closed_windows.retain(|key| key.pid != pid);
    }

    fn cancel_app_task(&mut self, pid: i32) {
        if self.startup_priority == Some(pid) {
            self.startup_priority = None;
        }
        self.applications.retain(|&queued| queued != pid);
        if let Some(app) = self.apps.get_mut(&pid) {
            app.task = None;
        }
        for read in &mut self.reads {
            if read.as_ref().is_some_and(|(source, _)| source.pid() == pid) {
                *read = None;
            }
        }
    }

    pub fn queue_refresh(&mut self, pid: i32) {
        self.queue_app(pid, EnumerationReason::Notification);
    }

    pub fn initializing(&self, pid: i32) -> bool {
        self.apps.get(&pid).is_some_and(|app| app.initializing)
    }

    pub fn prioritize_startup(&mut self, pid: i32) {
        if self.initializing(pid) {
            self.startup_priority = Some(pid);
            self.prioritize_app(pid);
        }
    }

    fn prioritize_app(&mut self, pid: i32) {
        if let Some(index) = self.applications.iter().position(|&id| id == pid) {
            self.applications.remove(index);
            self.applications.push_front(pid);
        }
    }

    fn queue_app(&mut self, pid: i32, reason: EnumerationReason) {
        let Some(app) = self.apps.get_mut(&pid) else {
            return;
        };
        if let Some(task) = &mut app.task {
            if reason == EnumerationReason::Periodic {
                task.part_of_sweep = true;
            } else if matches!(task.stage, AppStage::Enumerate) {
                task.repeat = Some(reason);
            } else {
                task.reason = reason;
            }
            return;
        }
        app.task = Some(AppTask {
            part_of_sweep: reason == EnumerationReason::Periodic,
            reason,
            ..AppTask::default()
        });
        self.applications.push_back(pid);
    }

    fn step_app(&mut self, pid: i32, now: Instant) -> bool {
        let closed = self.app_windows_closed(pid);
        let Some(app) = self.apps.get_mut(&pid) else {
            return false;
        };
        let Some(mut task) = app.task.take() else {
            return false;
        };
        if let Some(read) = task.reading.take() {
            let mut changed = false;
            let mut subscribe = None;
            match read.step(&app.info) {
                Ok(std::ops::ControlFlow::Continue(next)) => task.reading = Some(next),
                Ok(std::ops::ControlFlow::Break(window)) => {
                    let key = window.key;
                    if task.seen.insert(key) && !self.closed_windows.contains(&key) {
                        let delta = app.windows.adopt_window(window);
                        self.revision += u64::from(delta.visible);
                        changed = delta.document && app.info.browser.is_some();
                        subscribe = Some(key);
                    }
                }
                Err(error) => {
                    task.failed = true;
                    eprintln!("tiny-switcher: window in {}: {error:#}", app.info.name);
                }
            }
            app.task = Some(task);
            if let Some(key) = subscribe {
                self.subscribe_new(key);
            }
            self.requeue_app(pid);
            return changed;
        }
        match task.step(app, now, Element::application, observer) {
            Ok(std::ops::ControlFlow::Continue(next)) => {
                task.reading = next.map(WindowRead::Identity);
                app.task = Some(task);
                self.requeue_app(pid);
                return false;
            }
            Ok(std::ops::ControlFlow::Break(())) => {}
            Err(error) => {
                if matches!(task.stage, AppStage::Enumerate) {
                    app.windows_readable = false;
                }
                app.retry_at = Some(now + Duration::from_secs(2));
                eprintln!("tiny-switcher: PID {pid}: {error:#}; will retry");
            }
        }
        app.initializing = false;
        if self.startup_priority == Some(pid) {
            self.startup_priority = None;
        }
        self.revision += u64::from(closed != self.app_windows_closed(pid));
        if let Some(reason) = task.repeat {
            self.queue_app(pid, reason);
        }
        false
    }

    fn requeue_app(&mut self, pid: i32) {
        self.applications.push_back(pid);
        // Give the initial foreground pass every other application turn.
        if let Some(priority) = self.startup_priority
            && priority != pid
        {
            self.prioritize_app(priority);
        }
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
                Work::Application(pid) => changed |= self.step_app(pid, now),
                Work::Resume(lane) => changed |= self.continue_read(lane, now),
                Work::Sweep(key, stage) => {
                    changed |= self.check_window(key, stage);
                }
                Work::Metadata(key, change, lane) => {
                    let Ok(cached) = self.window(key) else {
                        self.metadata_retries.remove(&key);
                        continue;
                    };
                    match cached.is_live() {
                        Ok(true) => {
                            self.reads[lane as usize] = Some((
                                Source::Metadata(key, change),
                                WindowRead::Identity(cached.element.clone()),
                            ))
                        }
                        result => {
                            changed |=
                                self.refresh_changed_window(key, change, now, result.map(|_| None))
                        }
                    }
                }
                Work::Adopt(key) => {
                    if !self.can_adopt(key) {
                        self.adoptions.remove(&key);
                        continue;
                    }
                    let token = self.adoptions[&key].element_id;
                    match Element::remote(key.pid, token, 0.2)
                        .and_then(|e| e.context("Discovered AX element disappeared"))
                    {
                        Ok(element) => {
                            self.reads[ReadLane::Discovery as usize] =
                                Some((Source::Discovery(key), WindowRead::Role(element)))
                        }
                        Err(error) => changed |= self.adopt_discovered(key, now, Err(error)),
                    }
                }
            }
        }
        if !self.is_reconciling() {
            self.recovering = false;
        }
        changed
    }

    fn continue_read(&mut self, lane: ReadLane, now: Instant) -> bool {
        let Some((source, read)) = self.reads[lane as usize].take() else {
            return false;
        };
        let Some(app) = self.apps.get(&source.pid()) else {
            return false;
        };
        let result = match read.step(&app.info) {
            Ok(std::ops::ControlFlow::Continue(next)) => {
                self.reads[lane as usize] = Some((source, next));
                return false;
            }
            Ok(std::ops::ControlFlow::Break(window)) => Ok(window),
            Err(error) => Err(error),
        };
        match source {
            Source::Discovery(key) => self.adopt_discovered(key, now, result),
            Source::Metadata(key, change) => {
                self.refresh_changed_window(key, change, now, result.map(Some))
            }
        }
    }

    fn next_work(&mut self, now: Instant) -> Option<Work> {
        // Advance before dispatch: one slow operation can consume the whole slice.
        const LANES: usize = 5;
        for _ in 0..LANES {
            let lane = self.next_lane;
            self.next_lane = (lane + 1) % LANES;
            let work = match lane {
                0 => self
                    .reconciliation
                    .pop_front()
                    .map(|(key, stage)| Work::Sweep(key, stage)),
                1 => self.next_read(ReadLane::Notification, now),
                2 => self.next_read(ReadLane::Retry, now),
                3 => self.next_read(ReadLane::Discovery, now),
                _ => self.applications.pop_front().map(Work::Application),
            };
            if work.is_some() {
                return work;
            }
        }
        None
    }

    fn next_read(&self, lane: ReadLane, now: Instant) -> Option<Work> {
        if self.reads[lane as usize].is_some() {
            return Some(Work::Resume(lane));
        }
        let (key, change) = match lane {
            ReadLane::Notification => observers::next_changed()?,
            ReadLane::Retry => self.due_metadata(now)?,
            ReadLane::Discovery => return self.next_adoption(now).map(Work::Adopt),
        };
        if self
            .reads
            .iter()
            .flatten()
            .any(|(source, _)| matches!(source, Source::Metadata(active, _) if *active == key))
        {
            if matches!(lane, ReadLane::Notification) {
                observers::queue_changed(key, change);
            }
            return None;
        }
        Some(Work::Metadata(key, change, lane))
    }

    fn check_window(&mut self, key: WindowKey, stage: Check) -> bool {
        let Some(app) = self.apps.get_mut(&key.pid) else {
            return false;
        };
        if stage == Check::Live {
            let outcome = retain_live_window(&mut app.windows, key, self.recovering, |window| {
                window.is_live()
            });
            if outcome == RefreshOutcome::Closed {
                self.closed_windows.insert(key);
            }
            if matches!(outcome, RefreshOutcome::Closed | RefreshOutcome::Retired) {
                self.revision += 1;
                self.metadata_retries.remove(&key);
                return app.info.browser.is_some();
            }
            if outcome == RefreshOutcome::Live {
                self.reconciliation.push_front((key, Check::Subscriptions));
            }
            return false;
        }
        let Some(window) = app.windows.by_key_mut(key) else {
            return false;
        };
        let next = match stage {
            Check::Subscriptions | Check::SubscribeNew => {
                if let Some(observer) = &app.observer
                    && observer.retry_window(window)
                {
                    Some(stage)
                } else {
                    (stage == Check::Subscriptions).then_some(Check::Minimized)
                }
            }
            Check::Minimized => {
                match window.element.flag("AXMinimized") {
                    Ok(value) => {
                        self.revision += u64::from(value != window.minimized);
                        window.minimized = value;
                    }
                    Err(error) => {
                        eprintln!("tiny-switcher: minimized state for {key:?}: {error:#}")
                    }
                }
                Some(Check::Fullscreen)
            }
            Check::Fullscreen => {
                let previous = window.fullscreen;
                window.refresh_fullscreen();
                self.revision += u64::from(previous != window.fullscreen);
                None
            }
            Check::Live => unreachable!(),
        };
        if let Some(next) = next {
            self.reconciliation.push_front((key, next));
        }
        false
    }

    fn refresh_changed_window(
        &mut self,
        key: WindowKey,
        mut change: Change,
        now: Instant,
        read: Result<Option<Window>>,
    ) -> bool {
        if let Some((_, pending)) = self.metadata_retries.remove(&key) {
            change = change.max(pending);
        }
        let Some(app) = self.apps.get_mut(&key.pid) else {
            return false;
        };
        let read = read.and_then(|update| {
            ensure!(
                update.as_ref().is_none_or(|window| window.key == key),
                "Changed AX window identity"
            );
            Ok(update)
        });
        let outcome = match read {
            Ok(Some(update)) => {
                let Some(cached) = app.windows.by_key_mut(key) else {
                    return false;
                };
                // A concurrent enumeration can replace a retained handle between
                // read steps. Re-read the replacement rather than restoring the old one.
                if unsafe { CFEqual(cached.element.raw().cast(), update.element.raw().cast()) } == 0
                {
                    observers::queue_changed(key, change);
                    return false;
                }
                if let Some(task) = &mut app.task
                    && let Some(read) = &task.reading
                    && read.is_reading(&cached.element)
                {
                    task.reading = None;
                    task.seen.insert(key);
                }
                let delta = replace_window(cached, update, change);
                self.revision += u64::from(delta.visible);
                return app.info.browser.is_some() && delta.document;
            }
            other => retain_live_window(&mut app.windows, key, self.recovering, |_| {
                other.map(|_| false)
            }),
        };
        match outcome {
            RefreshOutcome::Failed => {
                self.metadata_retries
                    .insert(key, (now + Duration::from_secs(2), change));
            }
            RefreshOutcome::Missing | RefreshOutcome::Live => {}
            RefreshOutcome::Closed | RefreshOutcome::Retired => {
                self.revision += 1;
                if outcome == RefreshOutcome::Closed {
                    self.closed_windows.insert(key);
                }
                return app.info.browser.is_some();
            }
        }
        false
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
            || self.applications.iter().any(|pid| {
                self.apps[pid]
                    .task
                    .as_ref()
                    .is_some_and(|task| task.part_of_sweep)
            })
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

    pub fn queue_close_confirmation(&mut self, pid: i32) {
        // An enumeration already in progress may predate the close. queue_app
        // schedules another pass in that case, even for a readable application.
        self.queue_app(pid, EnumerationReason::CloseConfirmation);
        self.prioritize_app(pid);
    }

    pub fn enumerating(&self, pid: i32) -> bool {
        self.apps.get(&pid).is_some_and(|app| app.task.is_some())
    }

    pub fn refresh_inventory(&mut self) -> Result<()> {
        self.replace_inventory(inventory()?);
        Ok(())
    }

    pub fn resume(&mut self) {
        observers::reset_changes();
        self.metadata_retries.clear();
        self.adoptions.clear();
        self.rescans.clear();
        self.reads = Default::default();
        self.applications.clear();
        self.startup_priority = None;
        for app in self.apps.values_mut() {
            app.task = None;
            if app.retry_at.is_some() {
                app.retry_at = Some(Instant::now());
            }
            for window in &mut app.windows.items {
                window.subscriptions = None;
            }
        }
        self.revision += u64::from(!self.closed_windows.is_empty());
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
        self.discovery_targets_at(Instant::now())
    }

    fn discovery_targets_at(&self, now: Instant) -> Vec<discovery::Target> {
        let mut targets: Vec<_> = self
            .apps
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
                        !self.closed_windows.contains(&key)
                            && !self.adoptions.contains_key(&key)
                            && !self.rescans.contains_key(&key)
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
                    rescan: None,
                })
            })
            .collect();
        for (&key, &due) in &self.rescans {
            if due.is_some_and(|at| at <= now)
                && !self.adoptions.contains_key(&key)
                && self.can_adopt(key)
                && self
                    .inventory
                    .candidates
                    .get(&key.pid)
                    .is_some_and(|ids| ids.contains(&key.id))
            {
                targets.push(discovery::Target {
                    pid: key.pid,
                    ids: HashSet::from([key.id]),
                    rescan: Some(key.id),
                });
            }
        }
        targets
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
        if !self.can_adopt(key)
            || self.adoptions.contains_key(&key)
            || self
                .rescans
                .get(&key)
                .is_some_and(|due| due.is_none_or(|at| Instant::now() < at))
        {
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

    fn adopt_discovered(&mut self, key: WindowKey, now: Instant, read: Result<Window>) -> bool {
        let Some(mut item) = self.adoptions.remove(&key) else {
            return false;
        };
        if !self.can_adopt(key) {
            return false;
        }
        let Some(app) = self.apps.get_mut(&key.pid) else {
            return false;
        };
        match read.and_then(|update| {
            ensure!(update.key == key, "Discovered AX identity changed");
            Ok(update)
        }) {
            Ok(mut window) => {
                self.rescans.remove(&key);
                window.remote_id = Some(item.element_id);
                let delta = app.windows.adopt_window(window);
                self.revision += u64::from(delta.visible);
                let changed = delta.document && app.info.browser.is_some();
                self.subscribe_new(key);
                changed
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
                } else if let Some(due) = self.rescans.get_mut(&key) {
                    *due = None;
                    eprintln!("tiny-switcher: rescan exhausted for {key:?}; window unresolved");
                } else if self.rescans.len() < 1024 {
                    self.rescans.insert(key, Some(now + Duration::from_secs(2)));
                } else {
                    eprintln!("tiny-switcher: rescan queue full for {key:?}; window unresolved");
                }
                false
            }
        }
    }

    fn subscribe_new(&mut self, key: WindowKey) {
        let Some(app) = self.apps.get(&key.pid) else {
            return;
        };
        if app.observer.is_some()
            && app
                .windows
                .by_key(key)
                .is_some_and(|w| w.subscriptions.is_none())
            && !self.reconciliation.iter().any(|(target, _)| *target == key)
        {
            self.reconciliation.push_back((key, Check::SubscribeNew));
        }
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
            initializing: true,
            windows_readable: false,
            observer: None,
            retry_at: None,
            task: None,
        }
    }
}

impl AppTask {
    fn recover_inventory(&mut self) {
        if self.reason == EnumerationReason::Periodic {
            self.reason = EnumerationReason::Recovery;
        }
    }

    fn step(
        &mut self,
        tracked: &mut TrackedApp,
        now: Instant,
        application: impl FnOnce(i32) -> Result<Element>,
        observe: impl FnOnce(i32, bool) -> Result<Observer>,
    ) -> Result<std::ops::ControlFlow<(), Option<Element>>> {
        use std::ops::ControlFlow::{Break, Continue};
        let pid = tracked.info.pid;
        match self.stage {
            AppStage::Start => {
                if tracked.retry_at.is_some_and(|due| now < due) {
                    if self.reason == EnumerationReason::Periodic || tracked.app.is_none() {
                        return Ok(Break(()));
                    }
                    self.stage = AppStage::Enumerate;
                    return Ok(Continue(None));
                }
                self.retrying = tracked.retry_at.is_some();
                if tracked.app.is_none() {
                    tracked.retry_at = Some(now + Duration::from_secs(2));
                    tracked.app = Some(application(pid)?);
                }
                self.stage = AppStage::Observer;
            }
            AppStage::Observer => {
                if tracked.observer.is_none() {
                    match observe(pid, self.retrying) {
                        Ok(observer) => {
                            tracked.observer = Some(observer);
                            if self.retrying {
                                self.recover_inventory();
                            }
                        }
                        Err(error) => {
                            tracked.retry_at = Some(now + Duration::from_secs(2));
                            eprintln!("tiny-switcher: PID {pid}: {error:#}; will retry");
                        }
                    }
                }
                self.stage = AppStage::Subscriptions;
            }
            AppStage::Subscriptions => {
                if let Some(observer) = &mut tracked.observer {
                    let (more, recovered) = observer
                        .retry(pid, tracked.app.as_ref().context("Missing AX application")?);
                    if recovered == observers::Recovery::Inventory {
                        self.recover_inventory();
                    }
                    if more {
                        return Ok(Continue(None));
                    }
                    tracked.retry_at = None;
                }
                self.stage = AppStage::Focus;
            }
            AppStage::Focus | AppStage::FocusId(_) => {
                if let AppStage::FocusId(window) = &self.stage {
                    Observer::report_recovered_focus(pid, window);
                } else if let Some(observer) = &mut tracked.observer
                    && let Some(window) = observer
                        .recover_focus(pid, tracked.app.as_ref().context("Missing AX application")?)
                {
                    self.stage = AppStage::FocusId(window);
                    return Ok(Continue(None));
                }
                if self.reason == EnumerationReason::Periodic && tracked.windows_readable {
                    return Ok(Break(()));
                }
                self.stage = AppStage::Enumerate;
            }
            AppStage::Enumerate => {
                if let WindowElements::Done(complete) = self.cursor {
                    tracked.windows_readable = complete && !self.failed;
                    if !tracked.windows_readable {
                        tracked.retry_at = Some(now + Duration::from_secs(2));
                    }
                    return Ok(Break(()));
                }
                let app = tracked.app.as_ref().context("Missing AX application")?;
                return Ok(Continue(self.cursor.step(app)?));
            }
        }
        Ok(Continue(None))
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

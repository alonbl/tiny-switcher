use super::window_cache::{RefreshOutcome, replace_window, retain_live_window};
use super::{Change, Element, Tracker, Window, WindowKey, WindowRead, observers};
use anyhow::{Context, Result, ensure};
use core_foundation_sys::base::CFEqual;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Check {
    Live,
    SubscribeNew,
    Subscriptions,
    Minimized,
    Fullscreen,
}

pub(super) enum Work {
    Sweep(WindowKey, Check),
    Metadata(WindowKey, Change, ReadLane),
    Adopt(WindowKey),
    Application(i32),
    Resume(ReadLane),
}

#[derive(Clone, Copy)]
pub(super) enum ReadLane {
    Notification,
    Retry,
    Discovery,
}

pub(super) enum Source {
    Metadata(WindowKey, Change),
    Discovery(WindowKey),
}

impl Source {
    pub(super) fn pid(&self) -> i32 {
        match self {
            Self::Metadata(key, _) | Self::Discovery(key) => key.pid,
        }
    }
}

pub struct ReconciliationResult {
    pub browser_metadata_changed: bool,
    pub sweep_completed: bool,
}

impl Tracker {
    pub fn reconcile(&mut self) -> ReconciliationResult {
        let was_reconciling = self.is_reconciling();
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
        let idle = !self.is_reconciling();
        if idle {
            self.recovering = false;
        }
        ReconciliationResult {
            browser_metadata_changed: changed,
            sweep_completed: was_reconciling && idle,
        }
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

    pub(super) fn next_work(&mut self, now: Instant) -> Option<Work> {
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

    pub(super) fn refresh_changed_window(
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

    pub(super) fn subscribe_new(&mut self, key: WindowKey) {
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
}

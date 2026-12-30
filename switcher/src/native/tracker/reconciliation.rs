use super::scheduler::{Check, ReadLane, Source, Work};
use super::window_cache::{RefreshOutcome, replace_window, retain_live_window};
use super::{Change, Element, Tracker, Window, WindowKey, WindowRead, observers};
use anyhow::{Context, Result, ensure};
use core_foundation_sys::base::CFEqual;
use std::time::{Duration, Instant};

pub struct ReconciliationResult {
    pub newly_closed: Vec<WindowKey>,
    pub browser_metadata_changed: bool,
    pub sweep_completed: bool,
}

impl Tracker {
    pub fn reconcile(&mut self) -> ReconciliationResult {
        let deadline = Instant::now() + Duration::from_millis(10);
        let mut changed = false;
        while Instant::now() < deadline {
            let now = Instant::now();
            let Some(work) = self.next_work(now) else {
                break;
            };
            changed |= self.execute(work, now);
        }
        let idle = !self.is_reconciling();
        if idle {
            self.recovering = false;
        }
        ReconciliationResult {
            newly_closed: std::mem::take(&mut self.newly_closed),
            browser_metadata_changed: changed,
            sweep_completed: idle && std::mem::take(&mut self.sweep_active),
        }
    }

    fn execute(&mut self, work: Work, now: Instant) -> bool {
        match work {
            Work::Application(pid) => self.step_app(pid, now),
            Work::Resume(lane) => self.continue_read(lane, now),
            Work::Sweep(key, stage) => self.check_window(key, stage),
            Work::Metadata(key, change, lane) => {
                let Ok(cached) = self.window(key) else {
                    self.metadata_retries.remove(&key);
                    return false;
                };
                match cached.is_live() {
                    Ok(true) => {
                        self.reads[lane as usize] = Some((
                            Source::Metadata(key, change),
                            WindowRead::Identity(cached.element.clone()),
                        ));
                        false
                    }
                    result => self.refresh_changed_window(key, change, now, result.map(|_| None)),
                }
            }
            Work::Adopt(key) => {
                if !self.can_adopt(key) {
                    self.adoptions.remove(&key);
                    return false;
                }
                let token = self.adoptions[&key].element_id;
                match Element::remote(key.pid, token, 0.2)
                    .and_then(|e| e.context("Discovered AX element disappeared"))
                {
                    Ok(element) => {
                        self.reads[ReadLane::Discovery as usize] =
                            Some((Source::Discovery(key), WindowRead::Role(element)));
                        false
                    }
                    Err(error) => self.adopt_discovered(key, now, Err(error)),
                }
            }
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

    fn check_window(&mut self, key: WindowKey, stage: Check) -> bool {
        let Some(app) = self.apps.get_mut(&key.pid) else {
            return false;
        };
        if stage == Check::Live {
            let outcome = retain_live_window(&mut app.windows, key, self.recovering, |window| {
                window.is_live()
            });
            if outcome == RefreshOutcome::Live {
                self.reconciliation.push_front((key, Check::Subscriptions));
            }
            return self.record_retirement(key, outcome);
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
                if let Some(task) = &mut app.task {
                    task.retire_partial_read(cached);
                }
                if update.title_failed {
                    self.metadata_retries
                        .insert(key, (now + Duration::from_secs(2), Change::State));
                }
                let delta = replace_window(cached, update, change);
                self.revision += u64::from(delta.visible);
                return app.info.browser.is_some() && delta.document;
            }
            other => retain_live_window(&mut app.windows, key, self.recovering, |_| {
                other.map(|_| false)
            }),
        };
        if outcome == RefreshOutcome::Failed {
            self.metadata_retries
                .insert(key, (now + Duration::from_secs(2), change));
        }
        self.record_retirement(key, outcome)
    }

    fn record_retirement(&mut self, key: WindowKey, outcome: RefreshOutcome) -> bool {
        match outcome {
            RefreshOutcome::Closed => {
                if self.closed_windows.insert(key) {
                    self.newly_closed.push(key);
                }
            }
            RefreshOutcome::Retired => {}
            RefreshOutcome::Missing | RefreshOutcome::Live | RefreshOutcome::Failed => {
                return false;
            }
        }
        self.revision += 1;
        self.metadata_retries.remove(&key);
        self.adoptions.remove(&key);
        self.rescans.remove(&key);
        self.apps[&key.pid].info.browser.is_some()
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

    pub(super) fn subscribe_new(&mut self, key: WindowKey, now: Instant) {
        let Some(app) = self.apps.get(&key.pid) else {
            return;
        };
        let Some(window) = app.windows.by_key(key) else {
            return;
        };
        if window.title_failed {
            self.metadata_retries
                .entry(key)
                .or_insert((now + Duration::from_secs(2), Change::State));
        }
        if app.observer.is_some()
            && window.subscriptions.is_none()
            && !self.reconciliation.iter().any(|(target, _)| *target == key)
        {
            self.reconciliation.push_back((key, Check::SubscribeNew));
        }
    }
}

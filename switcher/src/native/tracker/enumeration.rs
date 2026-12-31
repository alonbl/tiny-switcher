use super::{Element, Observer, TrackedApp, Tracker, Window, WindowKey, WindowRead, observers};
use crate::native::{WindowElements, observers::observer};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::time::{Duration, Instant};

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
pub(super) struct AppTask {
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

impl Tracker {
    pub fn request_focus_recovery(&mut self, pid: i32) {
        self.update_focus_recovery(pid, true);
    }

    pub fn cancel_focus_recovery(&mut self, pid: i32) {
        self.update_focus_recovery(pid, false);
    }

    fn update_focus_recovery(&mut self, pid: i32, requested: bool) {
        if let Some(app) = self.apps.get_mut(&pid) {
            app.focus_recovery_pending = requested && app.observer.is_none();
            if let Some(observer) = &mut app.observer {
                if requested {
                    observer.request_recovery();
                } else {
                    observer.cancel_recovery();
                }
            }
            if let Some(task) = &mut app.task
                && matches!(task.stage, AppStage::FocusId(_))
            {
                task.stage = AppStage::Focus;
            }
        }
    }

    pub(super) fn cancel_app_tasks(&mut self, removed: &HashSet<i32>) {
        if self
            .startup_priority
            .is_some_and(|pid| removed.contains(&pid))
        {
            self.startup_priority = None;
        }
        self.applications.retain(|pid| !removed.contains(pid));
        for read in &mut self.reads {
            if read
                .as_ref()
                .is_some_and(|(source, _)| removed.contains(&source.pid()))
            {
                *read = None;
            }
        }
    }

    pub fn queue_refresh(&mut self, pid: i32) {
        self.queue_app(pid, EnumerationReason::Notification);
    }

    pub fn ensure_window_enumeration(&mut self, pid: i32) {
        if let Some(task) = self.apps.get_mut(&pid).and_then(|app| app.task.as_mut()) {
            task.recover_inventory();
        } else {
            self.queue_app(pid, EnumerationReason::Recovery);
        }
    }

    pub fn initializing(&self, pid: i32) -> bool {
        self.apps.get(&pid).is_some_and(|app| app.initializing)
    }

    pub fn prioritize_startup(&mut self, pid: i32) {
        if self.initializing(pid) {
            self.prioritize_enumeration(pid);
        }
    }

    pub fn prioritize_enumeration(&mut self, pid: i32) {
        if self.startup_priority != Some(pid) && self.enumerating(pid) {
            self.startup_priority = Some(pid);
            self.prioritize_app(pid);
        }
    }

    pub fn release_priority(&mut self, pid: i32) {
        self.startup_priority.take_if(|priority| *priority == pid);
    }

    fn prioritize_app(&mut self, pid: i32) {
        if let Some(index) = self.applications.iter().position(|&id| id == pid) {
            self.applications.remove(index);
            self.applications.push_front(pid);
        }
    }

    pub(super) fn queue_periodic(&mut self, pid: i32) {
        self.queue_app(pid, EnumerationReason::Periodic);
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

    pub(super) fn step_app(&mut self, pid: i32, now: Instant) -> bool {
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
            match task.accept_read(pid, read.step(&app.info)) {
                Ok(None) => {}
                Ok(Some(window)) => {
                    let key = window.key;
                    if !self.closed_windows.contains(&key) {
                        let delta = app.windows.adopt_window(window);
                        self.revision += u64::from(delta.visible);
                        changed = delta.document && app.info.browser.is_some();
                        subscribe = Some(key);
                    }
                }
                Err(error) => {
                    eprintln!("tiny-switcher: window in {}: {error:#}", app.info.name);
                }
            }
            app.task = Some(task);
            if let Some(key) = subscribe {
                self.subscribe_new(key, now);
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
        self.release_priority(pid);
        self.revision += u64::from(closed != self.app_windows_closed(pid));
        if let Some(reason) = task.repeat {
            self.queue_app(pid, reason);
            if reason == EnumerationReason::CloseConfirmation {
                self.prioritize_enumeration(pid);
            }
        }
        false
    }

    fn requeue_app(&mut self, pid: i32) {
        self.applications.push_back(pid);
        // Give the foreground pass every other application turn.
        if let Some(priority) = self.startup_priority
            && priority != pid
        {
            self.prioritize_app(priority);
        }
    }

    pub fn queue_close_confirmation(&mut self, pid: i32) {
        // An enumeration already in progress may predate the close. queue_app
        // schedules another pass in that case, even for a readable application.
        self.queue_app(pid, EnumerationReason::CloseConfirmation);
        self.prioritize_enumeration(pid);
    }

    pub fn enumerating(&self, pid: i32) -> bool {
        self.apps.get(&pid).is_some_and(|app| app.task.is_some())
    }
}

impl AppTask {
    pub(super) fn refreshing_inventory(&self) -> bool {
        self.reason != EnumerationReason::Periodic || matches!(self.stage, AppStage::Enumerate)
    }

    pub(super) fn part_of_sweep(&self) -> bool {
        self.part_of_sweep
    }

    pub(super) fn retire_partial_read(&mut self, window: &Window) {
        if self
            .reading
            .as_ref()
            .is_some_and(|read| read.is_reading(&window.element))
        {
            self.reading = None;
            self.seen.insert(window.key);
        }
    }

    fn accept_read(
        &mut self,
        pid: i32,
        result: Result<std::ops::ControlFlow<Window, WindowRead>>,
    ) -> Result<Option<Window>> {
        use std::ops::ControlFlow::{Break, Continue};
        match result {
            Ok(Continue(next)) => {
                // List, focused and main elements can all identify the same window.
                if let WindowRead::Title(_, id) = &next
                    && self.seen.contains(&WindowKey { pid, id: *id })
                {
                    return Ok(None);
                }
                self.reading = Some(next);
                Ok(None)
            }
            Ok(Break(window)) => {
                self.seen.insert(window.key);
                Ok(Some(window))
            }
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }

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
                    match observe(pid, self.retrying || tracked.focus_recovery_pending) {
                        Ok(observer) => {
                            tracked.focus_recovery_pending = false;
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
                    if let Some(observer) = &mut tracked.observer {
                        observer.report_recovered_focus(pid, window);
                    }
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

#[cfg(test)]
#[path = "../../../../tests/src/native.rs"]
mod tests;

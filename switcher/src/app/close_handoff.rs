use super::App;
use crate::model::{Mode, WindowKey};
use crate::native;
use anyhow::Result;
use std::collections::HashSet;
use std::time::{Duration, Instant};

const CLOSE_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_POLL: Duration = Duration::from_millis(100);

#[cfg(test)]
#[path = "../../../tests/src/close_handoff.rs"]
mod tests;

pub(super) struct PendingClose {
    window: native::Window,
    surfaces: HashSet<u32>,
    stage: CloseStage,
    deadline: Instant,
}

enum CloseStage {
    WaitingForRetirement,
    WaitingForClose { next_check: Instant },
    Reconciling,
    RetryAt(Instant),
    Enumerating,
}

impl PendingClose {
    pub(super) fn pid(&self) -> i32 {
        self.window.key.pid
    }
}

impl App {
    pub(super) fn watch_mouse_close(&mut self, now: Instant) {
        let Some((pid, _)) = self.history.current_focus() else {
            return;
        };
        let Some(app) = self.tracker.apps.get(&pid) else {
            return;
        };
        if let [window] = &app.windows[..] {
            // Most clicks don't close anything. Wait for tracker evidence without AX polling.
            self.pending_close = Some(PendingClose {
                window: window.clone(),
                surfaces: self.tracker.surface_ids(pid),
                stage: CloseStage::WaitingForRetirement,
                deadline: now + CLOSE_CONFIRMATION_TIMEOUT,
            });
        }
    }

    pub(super) fn window_retired(&mut self, key: WindowKey) {
        if let Some(pending) = &mut self.pending_close
            && pending.window.key == key
            && matches!(
                pending.stage,
                CloseStage::WaitingForRetirement | CloseStage::WaitingForClose { .. }
            )
            && Instant::now() < pending.deadline
        {
            self.tracker.prioritize_close(key.pid);
            pending.stage = CloseStage::Reconciling;
        }
    }

    pub(super) fn watch_close(
        &mut self,
        source_pid: Option<i32>,
        pressed_at: Instant,
        now: Instant,
        frontmost: impl FnOnce() -> Result<Option<i32>>,
    ) -> Result<()> {
        let deadline = pressed_at + CLOSE_CONFIRMATION_TIMEOUT;
        if now >= deadline || self.switching.session().is_some() {
            return self.user_interaction(frontmost);
        }
        let front = frontmost()?;
        self.user_interaction(|| Ok(front))?;
        if let Some(pid) = front
            && source_pid == Some(pid)
            && let Some(app) = self.tracker.apps.get(&pid)
            && let Some(window) = app.windows.iter().find(|window| {
                self.history.current_window(pid) == Some(window.key.id) || app.windows.len() == 1
            })
        {
            #[cfg(debug_assertions)]
            eprintln!("tiny-switcher: watching Cmd-W closure of {:?}", window.key);
            self.pending_close = Some(PendingClose {
                window: window.clone(),
                surfaces: self.tracker.surface_ids(pid),
                stage: CloseStage::WaitingForClose {
                    next_check: pressed_at + CLOSE_POLL,
                },
                deadline,
            });
        }
        Ok(())
    }

    pub(super) fn check_closed_window(
        &mut self,
        now: Instant,
        mut events_waiting: impl FnMut() -> bool,
    ) -> Result<()> {
        let Some((pending, target)) = self.poll_close(
            now,
            &mut events_waiting,
            native::frontmost,
            native::Window::is_live,
            native::Tracker::refresh_inventory,
            native::Tracker::has_visible_surface,
        )?
        else {
            return Ok(());
        };
        let mut deferred = false;
        self.focus_window(target, |app| {
            if native::frontmost()? != Some(pending.pid())
                || app.stopping()
                || Instant::now() >= pending.deadline
            {
                return Ok(false);
            }
            deferred = events_waiting();
            Ok(!deferred)
        })?;
        if deferred {
            self.pending_close = Some(pending);
        }
        Ok(())
    }

    fn poll_close(
        &mut self,
        now: Instant,
        events_waiting: impl FnOnce() -> bool,
        frontmost: impl FnOnce() -> Result<Option<i32>>,
        is_live: impl FnOnce(&native::Window) -> Result<bool>,
        refresh_inventory: impl FnOnce(&mut native::Tracker) -> Result<()>,
        visible: impl FnOnce(i32) -> Result<bool>,
    ) -> Result<Option<(PendingClose, WindowKey)>> {
        let Some(mut pending) = self.pending_close.take() else {
            return Ok(None);
        };
        let pid = pending.pid();
        if now >= pending.deadline {
            return Ok(None);
        }
        if matches!(pending.stage, CloseStage::WaitingForRetirement)
            || matches!(pending.stage, CloseStage::WaitingForClose { next_check } | CloseStage::RetryAt(next_check) if now < next_check)
        {
            self.pending_close = Some(pending);
            return Ok(None);
        }
        if frontmost()? != Some(pid) {
            return Ok(None);
        }
        match pending.stage {
            CloseStage::WaitingForClose { ref mut next_check } => {
                if is_live(&pending.window)? {
                    *next_check = now + CLOSE_POLL;
                } else {
                    self.tracker.prioritize_close(pid);
                    pending.stage = CloseStage::Reconciling;
                }
            }
            CloseStage::Reconciling | CloseStage::RetryAt(_)
                if !self.tracker.reconciling_pid(pid) =>
            {
                self.tracker.queue_close_confirmation(pid);
                pending.stage = CloseStage::Enumerating;
            }
            CloseStage::Enumerating if !self.tracker.enumerating(pid) && !events_waiting() => {
                refresh_inventory(&mut self.tracker)?;
                self.reconcile_window_ranks();
                if self.stopping() || Instant::now() >= pending.deadline {
                    return Ok(None);
                }
                if !self
                    .tracker
                    .ready_for_handoff(pid, &pending.surfaces, visible)?
                {
                    if self
                        .tracker
                        .apps
                        .get(&pid)
                        .is_some_and(|app| app.windows.is_empty())
                    {
                        // AX retirement can precede both the final AX list and the
                        // end of the WindowServer close animation.
                        pending.stage = CloseStage::RetryAt(now + CLOSE_POLL);
                        self.pending_close = Some(pending);
                    }
                    return Ok(None);
                }
                let entries = super::candidates::collect(&self.tracker, Mode::AllWindows, None);
                return Ok(self
                    .history
                    .next_window_after_close(pid, entries)
                    .map(|target| (pending, target)));
            }
            _ => {}
        }
        self.pending_close = Some(pending);
        Ok(None)
    }
}

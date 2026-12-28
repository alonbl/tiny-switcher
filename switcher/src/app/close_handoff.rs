use super::App;
use crate::{model::Mode, native};
use anyhow::Result;
use std::time::{Duration, Instant};

const CLOSE_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_POLL: Duration = Duration::from_millis(100);

#[cfg(test)]
#[path = "../../../tests/src/close_handoff.rs"]
mod tests;

pub(super) struct PendingClose {
    window: native::Window,
    stage: CloseStage,
    deadline: Instant,
}

enum CloseStage {
    WaitingForClose { next_check: Instant },
    Reconciling,
    Enumerating,
    Ready,
}

impl PendingClose {
    pub(super) fn pid(&self) -> i32 {
        self.window.key.pid
    }
}

impl App {
    pub(super) fn watch_close(
        &mut self,
        source_pid: Option<i32>,
        pressed_at: Instant,
        now: Instant,
        frontmost: impl FnOnce() -> Result<Option<i32>>,
    ) -> Result<()> {
        let deadline = pressed_at + CLOSE_CONFIRMATION_TIMEOUT;
        if now >= deadline || self.switching.session.is_some() {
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
        let Some(pending) = self.pending_close.as_mut() else {
            return Ok(());
        };
        if now >= pending.deadline {
            #[cfg(debug_assertions)]
            eprintln!(
                "tiny-switcher: Cmd-W closure was not confirmed for {:?}",
                pending.window.key
            );
            self.pending_close = None;
            return Ok(());
        }
        if matches!(pending.stage, CloseStage::WaitingForClose { next_check } if now < next_check) {
            return Ok(());
        }
        let pid = pending.window.key.pid;
        if matches!(pending.stage, CloseStage::Ready) && self.tracker.enumerating(pid) {
            // Recheck WindowServer inventory after the newer source pass finishes.
            pending.stage = CloseStage::Enumerating;
            return Ok(());
        }
        // A click or key press beyond the batch boundary can still cancel this handoff.
        if matches!(pending.stage, CloseStage::Ready) && events_waiting() {
            return Ok(());
        }
        if native::frontmost()? != Some(pid) {
            self.pending_close = None;
            return Ok(());
        }
        match pending.stage {
            CloseStage::WaitingForClose { ref mut next_check } => {
                if pending.window.is_live()? {
                    *next_check = now + CLOSE_POLL;
                } else {
                    self.tracker.prioritize_close(pid);
                    pending.stage = CloseStage::Reconciling;
                }
                return Ok(());
            }
            CloseStage::Reconciling => {
                if !self.tracker.reconciling_pid(pid) {
                    self.tracker.queue_close_confirmation(pid);
                    pending.stage = CloseStage::Enumerating;
                }
                return Ok(());
            }
            CloseStage::Enumerating => {
                if !self.tracker.enumerating(pid) {
                    self.tracker.refresh_inventory()?;
                    pending.stage = CloseStage::Ready;
                }
                return Ok(());
            }
            CloseStage::Ready => {}
        }
        let deadline = pending.deadline;
        if self.stopping() || Instant::now() >= deadline || !self.tracker.app_windows_closed(pid) {
            self.pending_close = None;
            return Ok(());
        }
        if let Some(target) = self
            .history
            .next_window_after_close(pid, self.entries(Mode::AllWindows, None))
        {
            let mut deferred = false;
            self.focus_window(target, |app| {
                if native::frontmost()? != Some(pid) || app.stopping() || Instant::now() >= deadline
                {
                    return Ok(false);
                }
                deferred = events_waiting();
                Ok(!deferred)
            })?;
            if deferred {
                return Ok(());
            }
        }
        self.pending_close = None;
        Ok(())
    }
}

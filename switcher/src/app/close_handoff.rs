use super::App;
use crate::{model::Mode, native};
use anyhow::Result;
use std::time::{Duration, Instant};

pub(super) struct PendingClose {
    window: native::Window,
    awaiting_inventory: bool,
    deadline: Instant,
    next_check: Instant,
}

impl PendingClose {
    pub(super) fn pid(&self) -> i32 {
        self.window.key.pid
    }
}

impl App {
    pub(super) fn watch_close(&mut self) -> Result<()> {
        self.cancel_focus();
        if self.session.is_none()
            && let Some(pid) = native::frontmost()?
            && let Some(app) = self.tracker.apps.get(&pid)
            && let Some(window) = app.windows.iter().find(|window| {
                self.history.current_window(pid) == Some(window.key.id) || app.windows.len() == 1
            })
        {
            #[cfg(debug_assertions)]
            eprintln!("tiny-switcher: watching Cmd-W closure of {:?}", window.key);
            self.pending_close = Some(PendingClose {
                window: window.clone(),
                awaiting_inventory: false,
                deadline: Instant::now() + Duration::from_secs(2),
                next_check: Instant::now() + Duration::from_millis(100),
            });
        }
        Ok(())
    }

    pub(super) fn check_closed_window(&mut self) -> Result<()> {
        let Some(pending) = self.pending_close.as_mut() else {
            return Ok(());
        };
        let now = Instant::now();
        if now >= pending.deadline {
            #[cfg(debug_assertions)]
            eprintln!(
                "tiny-switcher: Cmd-W closure was not confirmed for {:?}",
                pending.window.key
            );
            self.pending_close = None;
            return Ok(());
        }
        if now < pending.next_check {
            return Ok(());
        }
        pending.next_check = now + Duration::from_millis(100);
        let pid = pending.window.key.pid;
        if native::frontmost()? != Some(pid) {
            self.pending_close = None;
            return Ok(());
        }
        if !pending.awaiting_inventory {
            if pending.window.is_live()? {
                return Ok(());
            }
            pending.awaiting_inventory = true;
            self.tracker.refresh(pid)?;
            self.synchronize()?;
            // Let bounded reconciliation retire stale handles before deciding.
            return Ok(());
        }
        if self.tracker.is_reconciling() {
            return Ok(());
        }
        let deadline = pending.deadline;
        self.pending_close = None;
        self.tracker.refresh(pid)?;
        self.synchronize()?;
        if Instant::now() >= deadline || native::frontmost()? != Some(pid) {
            return Ok(());
        }
        if let Some(target) = self
            .history
            .next_window_after_close(pid, self.entries(Mode::AllWindows, None))
        {
            // A close request alone is not evidence of a close, nor of new focus.
            eprintln!(
                "tiny-switcher: last window of PID {pid} closed after Cmd-W; focusing {target:?}"
            );
            self.focus_window(target)?;
        }
        Ok(())
    }
}

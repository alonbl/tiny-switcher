use super::App;
use crate::model::SessionGeneration;
use crate::{model::WindowKey, native};
use anyhow::Result;
use std::time::Instant;

impl App {
    pub(super) fn observe_frontmost(&mut self, pid: i32, focused: Result<Option<u32>>) {
        match focused {
            Ok(Some(id)) => {
                self.history.observe_activation(pid, Some(id));
                return;
            }
            Err(error) => {
                eprintln!("tiny-switcher: focused window for PID {pid}: {error:#}");
                self.activation_read = Some(native::ActivationRead::new(pid));
            }
            Ok(None) => {}
        }
        self.observe_app_activation(pid, self.tracker.apps.contains_key(&pid));
    }

    pub(super) fn retry_focus(&mut self, batch: &mut super::EventBatch, pid: i32) {
        self.history.invalidate_focus(pid);
        self.activation_read = Some(native::ActivationRead::new(pid));
        batch.refresh.insert(pid);
    }

    pub(super) fn focus_window(
        &mut self,
        target: WindowKey,
        mut allowed: impl FnMut(&Self) -> Result<bool>,
    ) -> Result<()> {
        let result = self.tracker.focus(target, || allowed(self));
        if !matches!(result, Ok(true)) {
            self.history.transition.cancel();
        } else {
            self.history
                .transition
                .begin(target, self.ui.generation(), Instant::now());
            self.switching.raised(target);
        }
        result.map(|_| ())
    }

    fn refresh_foreground(&mut self, front: Option<i32>) {
        // The transition guard may have ignored focus in another application.
        self.history.settle_focus(front.map(|pid| (pid, None)));
        self.activation_read = front.map(native::ActivationRead::new);
    }

    pub(super) fn user_interaction(
        &mut self,
        frontmost: impl FnOnce() -> Result<Option<i32>>,
    ) -> Result<()> {
        self.interrupt_startup(None)?;
        self.switching.navigation_pair = None;
        self.pending_close = None;
        if self.history.transition.target().is_some() {
            self.refresh_foreground(frontmost()?);
        }
        Ok(())
    }

    pub(super) fn forget_app(
        &mut self,
        pid: i32,
        frontmost: impl FnOnce() -> Result<Option<i32>>,
    ) -> Result<()> {
        self.activation_read.take_if(|read| read.pid == pid);
        self.switching
            .navigation_pair
            .take_if(|pair| pair.cursor.pid == pid);
        if let Some(generation) = self.history.forget(pid) {
            self.refresh_foreground(frontmost()?.filter(|front| *front != pid));
            self.report_activation_error(
                generation,
                &format!("PID {pid} exited before focus verification"),
            )?;
        }
        Ok(())
    }

    pub(super) fn reconcile_closed_windows(
        &mut self,
        newly_closed: Vec<WindowKey>,
        frontmost: impl FnOnce() -> Result<Option<i32>>,
    ) -> Result<()> {
        let mut failed = None;
        for key in newly_closed {
            self.window_retired(key);
            self.switching
                .navigation_pair
                .take_if(|pair| pair.cursor == key || pair.sibling == key);
            if self.history.current_window(key.pid) == Some(key.id) {
                self.activation_read = Some(native::ActivationRead::new(key.pid));
            }
            if let Some(generation) = self.history.forget_window(key) {
                failed = Some((key, generation));
            }
        }
        if let Some((key, generation)) = failed {
            self.refresh_foreground(frontmost()?);
            self.report_activation_error(
                generation,
                &format!(
                    "PID {} window {} closed before focus verification",
                    key.pid, key.id
                ),
            )?;
        }
        Ok(())
    }

    pub(super) fn check_focus_transition(
        &mut self,
        now: Instant,
        mut frontmost: impl FnMut() -> Result<Option<i32>>,
        focused_window: impl FnOnce(i32) -> Result<Option<u32>>,
    ) -> Result<()> {
        let Some((target, generation)) = self.history.transition.due(now) else {
            return Ok(());
        };
        // A staged read may still hold the window from before this verification.
        self.activation_read = None;
        let mut verified_front = None;
        let observed = (|| -> Result<_> {
            let Some(pid) = frontmost()? else {
                return Ok((None, None, None));
            };
            let focused = focused_window(pid);
            let representative = if pid == target.pid && matches!(focused, Ok(None)) {
                self.tracker.visible_representative(pid)
            } else {
                Ok(None)
            };
            let front = frontmost()?;
            if front != Some(pid) {
                self.activation_read = front.map(native::ActivationRead::new);
                return Ok((front, None, None));
            }
            verified_front = front;
            Ok((front, focused?, representative?))
        })();
        let message = match observed {
            Ok((front, focused, representative)) => {
                if let Some(pid) = front {
                    self.observe_navigation_pair(pid, focused);
                }
                if self.history.settle_focus(front.map(|pid| (pid, focused))) {
                    return Ok(());
                }
                if representative == Some(target) {
                    self.history.observe_representative(target);
                    eprintln!(
                        "tiny-switcher: foreground PID {} reports no focused window; using app recency for its sole visible window {}",
                        target.pid, target.id
                    );
                    return Ok(());
                }
                format!(
                    "Window switch to PID {} window {} was not confirmed (observed PID {front:?}, window {focused:?})",
                    target.pid, target.id
                )
            }
            Err(error) => {
                self.refresh_foreground(verified_front);
                format!("Cannot verify selected window focus: {error:#}")
            }
        };
        self.report_activation_error(generation, &message)
    }

    pub(super) fn report_activation_error(
        &mut self,
        generation: SessionGeneration,
        message: &str,
    ) -> Result<()> {
        eprintln!("tiny-switcher: {message}");
        if generation != self.ui.generation() || self.switching.session().is_some() {
            self.ui.notice(message)
        } else {
            self.ui.error(message)
        }
    }
}

use super::App;
use crate::{model::WindowKey, native};
use anyhow::Result;
use std::time::{Duration, Instant};

impl App {
    pub(super) fn cancel_focus(&mut self) {
        self.history.cancel_focus();
        self.focus_deadline = None;
    }

    pub(super) fn observe_frontmost(&mut self, pid: i32, focused: Result<Option<u32>>) {
        let id = focused.unwrap_or_else(|error| {
            eprintln!("tiny-switcher: focused window for PID {pid}: {error:#}");
            None
        });
        self.history.observe_activation(pid, id);
    }

    pub(super) fn focus_window(&mut self, target: WindowKey) -> Result<()> {
        self.history.expect_focus(target);
        self.focus_deadline = Some((
            Instant::now() + Duration::from_secs(2),
            self.ui.generation(),
        ));
        if let Err(error) = self.tracker.focus(target) {
            self.cancel_focus();
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn check_focus_transition(&mut self) -> Result<()> {
        let Some(target) = self.history.pending_focus() else {
            self.focus_deadline = None;
            return Ok(());
        };
        let Some((_, generation)) = self
            .focus_deadline
            .filter(|(due, _)| Instant::now() >= *due)
        else {
            return Ok(());
        };
        self.focus_deadline = None;
        let observed = (|| -> Result<_> {
            let front = native::frontmost()?;
            let focused = front.map(native::focused).transpose()?.flatten();
            Ok((front, focused))
        })();
        let message = match observed {
            Ok((front, focused)) => {
                if self.history.settle_focus(front.map(|pid| (pid, focused))) {
                    return Ok(());
                }
                format!(
                    "Window switch to PID {} window {} was not confirmed (observed PID {front:?}, window {focused:?})",
                    target.pid, target.id
                )
            }
            Err(error) => {
                self.history.cancel_focus();
                format!("Cannot verify selected window focus: {error:#}")
            }
        };
        self.report_activation_error(generation, &message)
    }

    pub(super) fn report_activation_error(&mut self, generation: u64, message: &str) -> Result<()> {
        eprintln!("tiny-switcher: {message}");
        if generation != self.ui.generation() || self.session.is_some() {
            self.ui.notice(message)
        } else {
            self.ui.error(message)
        }
    }
}

use super::App;
use crate::model::SessionGeneration;
use crate::{model::WindowKey, native};
use anyhow::Result;
use std::time::Instant;

impl App {
    pub(super) fn observe_frontmost(&mut self, pid: i32, focused: Result<Option<u32>>) {
        let id = focused.unwrap_or_else(|error| {
            eprintln!("tiny-switcher: focused window for PID {pid}: {error:#}");
            None
        });
        self.history.observe_activation(pid, id);
    }

    pub(super) fn focus_window(&mut self, target: WindowKey) -> Result<()> {
        self.history
            .expect_focus(target, self.ui.generation(), Instant::now());
        if let Err(error) = self.tracker.focus(target) {
            self.history.cancel_focus();
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn check_focus_transition(&mut self, now: Instant) -> Result<()> {
        let Some((target, generation)) = self.history.focus_due(now) else {
            return Ok(());
        };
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

    pub(super) fn report_activation_error(
        &mut self,
        generation: SessionGeneration,
        message: &str,
    ) -> Result<()> {
        eprintln!("tiny-switcher: {message}");
        if generation != self.ui.generation() || self.switching.session.is_some() {
            self.ui.notice(message)
        } else {
            self.ui.error(message)
        }
    }
}

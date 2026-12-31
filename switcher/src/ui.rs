mod protocol;
mod transport;
use crate::{
    model::{Session, SessionGeneration},
    native::{Permission, Permissions},
};
use anyhow::{Context, Result, ensure};
use protocol::Message;
pub use protocol::{MouseAction, MouseCommand, PageBinding};
use std::{
    process::Child,
    sync::{Arc, atomic::AtomicBool, mpsc::SyncSender},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use transport::{FaviconBatch, FaviconQueue, Frame, PendingSelection};
const SHOW_DELAY: Duration = Duration::from_millis(200);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presentation {
    Idle(SessionGeneration),
    Preparing(SessionGeneration, Instant),
    Visible(SessionGeneration),
}

enum Highlight {
    Original,
    Pending(u64),
    DisplayedAt(u64),
}

pub struct Ui {
    child: Child,
    outgoing: Option<SyncSender<Frame>>,
    pending_selection: Option<PendingSelection>,
    writer: Option<JoinHandle<Result<()>>>,
    reader: Option<JoinHandle<Result<()>>>,
    shutting_down: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    shutdown_timeout: Duration,
    presentation: Presentation,
    shortcut_ns: Option<u64>,
    highlight: Highlight,
    favicons: Arc<FaviconQueue>,
}

impl Ui {
    pub fn check_click(&mut self, mouse_down_ns: u64) -> Result<()> {
        self.send(Message::CheckClick {
            generation: self.generation(),
            mouse_down_ns,
        })
    }

    pub fn record_shortcut(&mut self, uptime_ns: u64) {
        self.shortcut_ns = (std::env::var_os("TINY_SWITCHER_PERF").as_deref()
            == Some("1".as_ref()))
        .then_some(uptime_ns);
    }

    pub fn begin_session(&mut self, session: &Session, now: Instant) -> Result<()> {
        let Presentation::Idle(last) = self.presentation else {
            anyhow::bail!("UI session already active");
        };
        let generation = last.next().context("UI generation exhausted")?;
        self.favicons.replace(None)?;
        self.presentation = Presentation::Preparing(generation, now + SHOW_DELAY);
        self.highlight = Highlight::Original;
        crate::input::set_overlay_open(true);
        self.update_snapshot(session)
    }

    pub fn select(&mut self, session: &Session) -> Result<()> {
        ensure!(self.accepts(self.generation()), "No active UI session");
        ensure!(
            session.selected < session.entries.len(),
            "Invalid selection"
        );
        self.send(Message::Select {
            generation: self.generation(),
            selected: session.selected,
        })
    }

    pub fn highlighted(&mut self, generation: SessionGeneration, revision: u64, uptime_ns: u64) {
        if self.accepts(generation)
            && matches!(self.highlight, Highlight::Pending(r) if r == revision)
        {
            self.highlight = Highlight::DisplayedAt(uptime_ns);
        }
    }

    pub fn can_confirm(&self, pressed_ns: u64) -> bool {
        match self.highlight {
            Highlight::Original => true,
            Highlight::Pending(_) => false,
            Highlight::DisplayedAt(time) => pressed_ns >= time,
        }
    }

    pub fn replace_highlight(&mut self, revision: u64) {
        self.highlight = Highlight::Pending(revision);
    }

    pub fn update_snapshot(&mut self, session: &Session) -> Result<()> {
        self.send(match self.presentation {
            Presentation::Idle(_) => anyhow::bail!("No active UI session"),
            Presentation::Preparing(generation, _) => Message::Prepare {
                generation,
                mode: session.mode,
                selected: session.selected,
                entries: &session.entries,
            },
            Presentation::Visible(generation) => Message::Show {
                generation,
                highlight_revision: match self.highlight {
                    Highlight::Pending(revision) => Some(revision),
                    _ => None,
                },
                shortcut_ns: self.shortcut_ns,
                mode: session.mode,
                selected: session.selected,
                entries: &session.entries,
            },
        })
    }

    pub fn reveal(&mut self, session: &Session, now: Instant, command_down: bool) -> Result<()> {
        if command_down
            && !session.is_committing()
            && let Presentation::Preparing(generation, due) = self.presentation
            && now > due
        {
            self.presentation = Presentation::Visible(generation);
            self.update_snapshot(session)?;
        }
        Ok(())
    }

    pub fn hide(&mut self) -> Result<()> {
        self.retire(Message::Hide)
    }

    fn retire(&mut self, message: Message<'_>) -> Result<()> {
        self.presentation = Presentation::Idle(self.generation());
        crate::input::set_overlay_open(false);
        self.favicons.replace(None)?;
        self.send(message)
    }

    pub fn start_replacement(&mut self) -> Result<()> {
        self.highlight = Highlight::Original;
        let next = self
            .generation()
            .next()
            .context("UI generation exhausted")?;
        self.presentation = match self.presentation {
            Presentation::Idle(_) => anyhow::bail!("No session to replace"),
            Presentation::Preparing(_, due) => Presentation::Preparing(next, due),
            Presentation::Visible(_) => Presentation::Visible(next),
        };
        self.favicons.replace(None)?;
        // Retire old clicks and layout replies before waiting for the new mode's focus.
        self.send(Message::Hide)
    }

    pub fn reset_previews(&mut self) -> Result<()> {
        self.send(Message::Resetpreviews)
    }
    pub fn permissions(&mut self, permissions: Permissions, tap_unavailable: bool) -> Result<()> {
        self.send(Message::Permissions {
            accessibility: permissions.accessibility,
            listen_access: permissions.listen_access,
            input_monitoring_required: permissions.missing_permission(tap_unavailable)
                == Some(Permission::InputMonitoring),
        })
    }
    pub fn error(&mut self, message: &str) -> Result<()> {
        self.retire(Message::Error { message })
    }

    pub fn notice(&mut self, message: &str) -> Result<()> {
        self.send(Message::Notice { message })
    }

    pub fn visible(&self) -> bool {
        matches!(self.presentation, Presentation::Visible(_))
    }

    pub fn accepts(&self, generation: SessionGeneration) -> bool {
        !matches!(self.presentation, Presentation::Idle(_)) && self.generation() == generation
    }

    pub fn generation(&self) -> SessionGeneration {
        match self.presentation {
            Presentation::Idle(g) | Presentation::Preparing(g, _) | Presentation::Visible(g) => g,
        }
    }

    pub fn pages(&mut self, pages: &[PageBinding]) -> Result<()> {
        if pages.is_empty() {
            return Ok(());
        }
        self.send(Message::Pages {
            generation: self.generation(),
            pages,
        })
    }

    pub fn favicons(
        &mut self,
        generation: SessionGeneration,
        icons: Vec<crate::favicons::Icon>,
    ) -> Result<()> {
        self.favicons.replace(Some(FaviconBatch {
            generation,
            icons: icons.into(),
        }))
    }

    pub fn favicon_access(&mut self, available: bool) -> Result<()> {
        self.send(Message::Faviconaccess { available })
    }
}

#[cfg(test)]
#[path = "../../tests/src/ui.rs"]
mod tests;

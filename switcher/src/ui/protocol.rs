use crate::{
    Event,
    model::{Entry, InputSequence, Mode, PageId, SessionGeneration},
    native::Permission,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::num::NonZeroUsize;
pub(super) const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
#[derive(Serialize)]
pub struct PageBinding {
    pub pid: i32,
    pub window_id: u32,
    pub page_id: Option<PageId>,
}

#[derive(Serialize)]
#[serde(tag = "command", rename_all = "lowercase")]
pub(super) enum Message<'a> {
    CheckClick {
        generation: SessionGeneration,
        mouse_down_ns: u64,
    },
    Select {
        generation: SessionGeneration,
        selected: usize,
    },
    Prepare {
        generation: SessionGeneration,
        mode: Mode,
        selected: usize,
        entries: &'a [Entry],
    },
    Show {
        generation: SessionGeneration,
        #[serde(skip_serializing_if = "Option::is_none")]
        highlight_revision: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        shortcut_ns: Option<u64>,
        mode: Mode,
        selected: usize,
        entries: &'a [Entry],
    },
    Hide,
    Resetpreviews,
    Permissions {
        accessibility: bool,
        listen_access: bool,
        input_monitoring_required: bool,
    },
    Error {
        message: &'a str,
    },
    Notice {
        message: &'a str,
    },
    Pages {
        generation: SessionGeneration,
        pages: &'a [PageBinding],
    },
    Favicons {
        generation: SessionGeneration,
        icons: &'a [crate::favicons::Icon],
    },
    Faviconaccess {
        available: bool,
    },
}

#[derive(Default)]
struct Frame(Vec<u8>);

impl std::io::Write for Frame {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_MESSAGE_BYTES - self.0.len() {
            return Err(std::io::Error::other("UI message exceeds 1 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn display_label(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let prefix = text.floor_char_boundary(limit - "...".len());
    format!("{}...", &text[..prefix])
}

pub(super) fn encode(message: Message<'_>) -> Result<Vec<u8>> {
    let mut frame = Frame::default();
    let shortened;
    let mut message = message;
    if let Err(error) = serde_json::to_writer(&mut frame, &message) {
        let (Message::Prepare { entries, .. } | Message::Show { entries, .. }) = &mut message
        else {
            return Err(error.into());
        };
        // Reserve space for the header and fixed entry fields. A control byte
        // can occupy six JSON bytes, and each entry carries two display labels.
        let limit = (MAX_MESSAGE_BYTES - 256)
            .checked_div(entries.len())
            .unwrap_or_default()
            .saturating_sub(160)
            / 12;
        let limit = limit.max("...".len());
        shortened = entries
            .iter()
            .map(|entry| Entry {
                title: display_label(&entry.title, limit),
                app_name: display_label(&entry.app_name, limit),
                ..*entry
            })
            .collect::<Vec<_>>();
        *entries = &shortened;
        frame.0.clear();
        serde_json::to_writer(&mut frame, &message)?;
    }
    frame.0.push(b'\n');
    Ok(frame.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseCommand {
    Select,
    Close,
    Quit,
}

#[derive(Debug)]
pub struct MouseAction {
    pub mouse_down_ns: Option<u64>,
    pub event_number: i64,
    pub command: MouseCommand,
    pub generation: SessionGeneration,
    pub pid: i32,
    pub window_id: Option<u32>,
    pub sequence: InputSequence,
}

pub(super) enum Response {
    Ready,
    Quit,
    Event(Event),
}

impl Response {
    pub(super) fn parse(line: &str) -> Result<Self> {
        Ok(match line {
            "READY" => Self::Ready,
            "QUIT" => Self::Quit,
            "RESET_PERMISSIONS" => Self::Event(Event::ResetPermissions),
            "REQUEST_FAVICON_ACCESS" => Self::Event(Event::RequestFaviconAccess),
            "REQUEST_ACCESSIBILITY" => {
                Self::Event(Event::RequestPermission(Permission::Accessibility))
            }
            "REQUEST_INPUT_MONITORING" => {
                Self::Event(Event::RequestPermission(Permission::InputMonitoring))
            }
            _ => Self::Event(StructuredResponse::parse(line)?),
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "lowercase", deny_unknown_fields)]
enum StructuredResponse {
    Highlighted {
        generation: SessionGeneration,
        revision: u64,
        uptime_ns: std::num::NonZeroU64,
    },
    Select {
        mouse_down_ns: Option<u64>,
        #[serde(default)]
        event_number: i64,
        generation: SessionGeneration,
        pid: i32,
        window_id: Option<u32>,
    },
    Close {
        mouse_down_ns: Option<u64>,
        #[serde(default)]
        event_number: i64,
        generation: SessionGeneration,
        pid: i32,
        window_id: Option<u32>,
    },
    Quit {
        mouse_down_ns: Option<u64>,
        #[serde(default)]
        event_number: i64,
        generation: SessionGeneration,
        pid: i32,
    },
    Layout {
        generation: SessionGeneration,
        columns: NonZeroUsize,
        frame: [f64; 4],
        presented_ns: Option<std::num::NonZeroU64>,
        checked_mouse_down_ns: Option<u64>,
    },
    Dispatched {
        generation: SessionGeneration,
        mouse_down_ns: u64,
        event_number: i64,
    },
    Retryfavicons {
        generation: SessionGeneration,
        page_id: PageId,
    },
}

impl StructuredResponse {
    fn parse(line: &str) -> Result<Event> {
        let action = match serde_json::from_str::<Self>(line)? {
            Self::Highlighted {
                generation,
                revision,
                uptime_ns,
            } => {
                return Ok(Event::Highlighted(generation, revision, uptime_ns.get()));
            }
            Self::Retryfavicons {
                generation,
                page_id,
            } => {
                return Ok(Event::RetryFavicons(generation, page_id));
            }
            Self::Select {
                mouse_down_ns,
                event_number,
                generation,
                pid,
                window_id,
            } => MouseAction {
                mouse_down_ns,
                event_number,
                command: MouseCommand::Select,
                generation,
                pid,
                window_id,
                sequence: crate::input::next_sequence()?,
            },
            Self::Close {
                mouse_down_ns,
                event_number,
                generation,
                pid,
                window_id,
            } => MouseAction {
                mouse_down_ns,
                event_number,
                command: MouseCommand::Close,
                generation,
                pid,
                window_id,
                sequence: crate::input::next_sequence()?,
            },
            Self::Quit {
                mouse_down_ns,
                event_number,
                generation,
                pid,
            } => MouseAction {
                mouse_down_ns,
                event_number,
                command: MouseCommand::Quit,
                generation,
                pid,
                window_id: None,
                sequence: crate::input::next_sequence()?,
            },
            Self::Dispatched {
                generation,
                mouse_down_ns,
                event_number,
            } => {
                return Ok(Event::MouseDispatched(
                    generation,
                    mouse_down_ns,
                    event_number,
                ));
            }
            Self::Layout {
                generation,
                columns,
                frame,
                presented_ns,
                checked_mouse_down_ns,
            } => {
                ensure!(
                    columns.get() <= 256 && frame[0] < frame[2] && frame[1] < frame[3],
                    "Invalid switcher layout"
                );
                return Ok(Event::Layout {
                    generation,
                    columns,
                    frame,
                    presented_ns: presented_ns.map(std::num::NonZeroU64::get),
                    checked_mouse_down_ns,
                });
            }
        };
        ensure!(
            action.pid > 0 && action.window_id != Some(0),
            "Invalid switcher mouse target"
        );
        Ok(Event::Mouse(action))
    }
}

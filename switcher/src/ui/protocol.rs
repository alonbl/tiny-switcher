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
        shortcut_ns: Option<u64>,
        mode: Mode,
        selected: usize,
        entries: &'a [Entry],
    },
    Hide,
    Resetpreviews,
    Permissions {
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

pub(super) fn encode(message: Message<'_>) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&message)?;
    ensure!(bytes.len() <= MAX_MESSAGE_BYTES, "UI message exceeds 1 MiB");
    bytes.push(b'\n');
    Ok(bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseCommand {
    Select,
    Close,
}

#[derive(Debug)]
pub struct MouseAction {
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
    Select {
        generation: SessionGeneration,
        pid: i32,
        window_id: Option<u32>,
    },
    Close {
        generation: SessionGeneration,
        pid: i32,
        window_id: Option<u32>,
    },
    Layout {
        generation: SessionGeneration,
        columns: NonZeroUsize,
    },
    Retryfavicons {
        generation: SessionGeneration,
        page_id: PageId,
    },
}

impl StructuredResponse {
    fn parse(line: &str) -> Result<Event> {
        let action = match serde_json::from_str::<Self>(line)? {
            Self::Retryfavicons {
                generation,
                page_id,
            } => {
                return Ok(Event::RetryFavicons(generation, page_id));
            }
            Self::Select {
                generation,
                pid,
                window_id,
            } => MouseAction {
                command: MouseCommand::Select,
                generation,
                pid,
                window_id,
                sequence: crate::input::next_sequence()?,
            },
            Self::Close {
                generation,
                pid,
                window_id,
            } => MouseAction {
                command: MouseCommand::Close,
                generation,
                pid,
                window_id,
                sequence: crate::input::next_sequence()?,
            },
            Self::Layout {
                generation,
                columns,
            } => {
                ensure!(columns.get() <= 256, "Invalid switcher layout");
                return Ok(Event::Layout {
                    generation,
                    columns,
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

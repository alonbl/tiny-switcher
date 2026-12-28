mod app;
mod browser_icons;
mod discovery;
mod favicons;
pub mod hotkey_guard;
mod hotkey_process;
mod hotkeys;
mod input;
mod model;
mod native;
mod ui;

#[cfg(test)]
#[path = "../../tests/src/process_fixture.rs"]
mod process_fixture;

pub use app::run;
pub(crate) use app::{Event, emit};
pub(crate) use tiny_switcher_common::STOP;

#[derive(serde::Serialize, serde::Deserialize)]
pub enum HotkeyGuardMessage {
    Ready,
}

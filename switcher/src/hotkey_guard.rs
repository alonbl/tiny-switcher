use std::io::{Read, Write};

use tiny_switcher_common::state_lock;

use crate::HotkeyGuardMessage;
use anyhow::{Result, ensure};

// AppKit loads the SkyLight symbols used by the native shortcut APIs.
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

type SetSymbolicHotkey = unsafe extern "C" fn(i32, bool) -> i32;
type IsSymbolicHotkeyEnabled = unsafe extern "C" fn(i32) -> bool;

struct NativeShortcuts {
    set: SetSymbolicHotkey,
    original: Vec<(i32, bool)>,
}

impl NativeShortcuts {
    fn suppress() -> Result<Self> {
        let set =
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGSSetSymbolicHotKeyEnabled".as_ptr()) };
        let get =
            unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGSIsSymbolicHotKeyEnabled".as_ptr()) };
        ensure!(
            !set.is_null() && !get.is_null(),
            "macOS native shortcut APIs are unavailable"
        );
        let set: SetSymbolicHotkey = unsafe { std::mem::transmute(set) };
        let get: IsSymbolicHotkeyEnabled = unsafe { std::mem::transmute(get) };
        let mut guard = Self {
            set,
            original: Vec::new(),
        };
        // Only Dock's forward/backward app switchers. Cmd-` is handled by AppKit,
        // after Carbon hotkeys, and needs no symbolic-hotkey suppression.
        for id in [1, 2] {
            let enabled = unsafe { get(id) };
            guard.original.push((id, enabled));
            let status = unsafe { set(id, false) };
            ensure!(
                status == 0,
                "Cannot suppress native shortcut {id}: CGError {status}"
            );
        }
        Ok(guard)
    }

    fn restore(&mut self) -> Result<()> {
        let mut failures = Vec::new();
        self.original.retain(|&(id, enabled)| {
            let status = unsafe { (self.set)(id, enabled) };
            if status == 0 {
                false
            } else {
                failures.push(format!("{id}: CGError {status}"));
                true
            }
        });
        ensure!(
            failures.is_empty(),
            "Cannot restore native shortcuts: {}",
            failures.join(", ")
        );
        Ok(())
    }
}

impl Drop for NativeShortcuts {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("tiny-switcher: {error:#}");
        }
    }
}

pub fn run() -> Result<()> {
    // The pipe, not a shared terminal signal, defines the parent's lifetime.
    for signal in [libc::SIGINT, libc::SIGTERM] {
        ensure!(
            unsafe { libc::signal(signal, libc::SIG_IGN) } != libc::SIG_ERR,
            "Cannot protect native shortcut restoration helper from signal {signal}"
        );
    }
    let _lock = state_lock("hotkeys.lock")?;
    let mut native = NativeShortcuts::suppress()?;
    serde_json::to_writer(std::io::stdout(), &HotkeyGuardMessage::Ready)?;
    writeln!(std::io::stdout())?;
    std::io::stdout().flush()?;
    let mut byte = [0];
    let result = std::io::stdin().read(&mut byte);
    native.restore()?;
    ensure!(
        result? == 0,
        "Unexpected data on shortcut guard lifetime pipe"
    );
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/src/hotkey_guard.rs"]
mod tests;

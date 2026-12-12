use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::SyncSender;
use std::thread::JoinHandle;

use anyhow::{Result, anyhow};
use core_foundation_sys::base::CFRelease;
use core_foundation_sys::mach_port::{CFMachPortCreateRunLoopSource, CFMachPortRef};
use core_foundation_sys::runloop::*;
use core_graphics::sys::CGEventRef;

use crate::{Event, STOP, model::Mode};
use std::sync::atomic::{AtomicBool, Ordering};

static OVERLAY_OPEN: AtomicBool = AtomicBool::new(false);

pub fn set_overlay_open(open: bool) {
    OVERLAY_OPEN.store(open, Ordering::Relaxed);
}

const CMD: u64 = 1 << 20;
const SHIFT: u64 = 1 << 17;
const OTHER_MODIFIERS: u64 = (1 << 18) | (1 << 19);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Cycle(Mode, bool),
    Commit,
    Cancel,
    CloseRequested,
    Confirm,
}

#[derive(Default)]
struct Keys {
    active: bool,
    overlay_open: bool,
    swallowed: HashSet<i64>,
}

impl Keys {
    fn handle(&mut self, kind: u32, key: i64, flags: u64) -> (bool, Option<Action>) {
        if kind == 11 {
            return (self.swallowed.remove(&key), None);
        }
        if kind == 12 && flags & CMD == 0 && self.active {
            self.active = false;
            return (false, Some(Action::Commit));
        }
        if kind != 10 {
            return (false, None);
        }
        if key == 53 && (self.active || self.overlay_open) {
            self.active = false;
            self.swallowed.insert(key);
            return (true, Some(Action::Cancel));
        }
        if key == 36 && self.overlay_open {
            self.active = false;
            self.swallowed.insert(key);
            return (true, Some(Action::Confirm));
        }
        if !self.active
            && !self.overlay_open
            && key == 13
            && flags & CMD != 0
            && flags & (SHIFT | OTHER_MODIFIERS) == 0
        {
            return (false, Some(Action::CloseRequested));
        }
        if flags & CMD != 0 && flags & OTHER_MODIFIERS == 0 && (key == 48 || key == 50) {
            self.active = true;
            self.swallowed.insert(key);
            return (
                true,
                Some(Action::Cycle(
                    if key == 48 {
                        Mode::AllWindows
                    } else {
                        Mode::AppWindows
                    },
                    flags & SHIFT != 0,
                )),
            );
        }
        (false, None)
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef,
        info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
}

struct TapState {
    keys: Keys,
    sender: SyncSender<Event>,
    tap: CFMachPortRef,
}

extern "C" fn callback(
    _: *mut c_void,
    kind: u32,
    event: CGEventRef,
    info: *mut c_void,
) -> CGEventRef {
    // The box outlives the tap and is accessed only on its dedicated run-loop thread.
    let state = unsafe { &mut *info.cast::<TapState>() };
    if kind == 0xffff_fffe || kind == 0xffff_ffff {
        state.keys.active = false;
        eprintln!("tiny-switcher: event tap disabled; cancelling selection and re-enabling");
        if state.sender.try_send(Event::Input(Action::Cancel)).is_err() {
            eprintln!("tiny-switcher: cannot queue tap cancellation; stopping");
            STOP.store(true, Ordering::Relaxed);
            return event;
        }
        unsafe { CGEventTapEnable(state.tap, true) };
        return event;
    }
    if event.is_null() {
        return event;
    }
    if kind == 1 || kind == 3 {
        if state.sender.try_send(Event::UserInteraction).is_err() {
            eprintln!("tiny-switcher: cannot queue user interaction; stopping");
            STOP.store(true, Ordering::Relaxed);
        }
        return event;
    }
    state.keys.overlay_open = OVERLAY_OPEN.load(Ordering::Relaxed);
    let (absorb, action) = state.keys.handle(
        kind,
        unsafe { CGEventGetIntegerValueField(event, 9) },
        unsafe { CGEventGetFlags(event) },
    );
    if kind == 10 && action.is_none() && state.sender.try_send(Event::UserInteraction).is_err() {
        eprintln!("tiny-switcher: cannot queue user interaction; stopping");
        STOP.store(true, Ordering::Relaxed);
    }
    if let Some(action) = action
        && state.sender.try_send(Event::Input(action)).is_err()
    {
        eprintln!("tiny-switcher: input queue full or closed; stopping");
        STOP.store(true, Ordering::Relaxed);
        unsafe { CGEventTapEnable(state.tap, false) };
        return event;
    }
    if absorb { ptr::null_mut() } else { event }
}

pub fn start(sender: SyncSender<Event>) -> Result<Option<JoinHandle<()>>> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || unsafe {
        let mut state = Box::new(TapState {
            keys: Keys::default(),
            sender,
            tap: ptr::null_mut(),
        });
        let tap = CGEventTapCreate(
            0,
            0,
            0,
            (1 << 1) | (1 << 3) | (1 << 10) | (1 << 11) | (1 << 12),
            callback,
            (&mut *state as *mut TapState).cast(),
        );
        if tap.is_null() {
            let _ = ready_tx.send(Ok(false));
            return;
        }
        state.tap = tap;
        let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
        if source.is_null() {
            CFRelease(tap.cast());
            let _ = ready_tx.send(Err(anyhow!("Cannot create the event tap run-loop source")));
            return;
        }
        CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        if ready_tx.send(Ok(true)).is_ok() {
            while !STOP.load(Ordering::Relaxed) {
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.1, 0);
            }
        }
        CGEventTapEnable(tap, false);
        CFRunLoopRemoveSource(CFRunLoopGetCurrent(), source, kCFRunLoopCommonModes);
        CFRelease(source.cast());
        CFRelease(tap.cast());
    });
    let ready = ready_rx.recv().map_err(|e| anyhow!(e));
    if matches!(&ready, Ok(Ok(true))) {
        return Ok(Some(thread));
    }
    thread
        .join()
        .map_err(|_| anyhow!("Event tap thread panicked during startup"))?;
    ready??;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_pinned_overlay_accepts_escape_and_return_after_command_release() {
        let mut keys = Keys {
            overlay_open: true,
            ..Keys::default()
        };
        assert_eq!(keys.handle(10, 53, 0), (true, Some(Action::Cancel)));
        assert_eq!(keys.handle(11, 53, 0), (true, None));
        assert_eq!(keys.handle(10, 36, 0), (true, Some(Action::Confirm)));
        assert_eq!(keys.handle(11, 36, 0), (true, None));
        assert_eq!(keys.handle(10, 13, CMD), (false, None));
    }

    #[test]
    fn command_w_is_observed_without_consuming_it_or_its_keyup() {
        let mut keys = Keys::default();
        assert_eq!(
            keys.handle(10, 13, CMD),
            (false, Some(Action::CloseRequested))
        );
        assert_eq!(keys.handle(11, 13, CMD), (false, None));
        assert_eq!(keys.handle(12, 55, 0), (false, None));
        assert_eq!(keys.handle(10, 13, CMD | SHIFT), (false, None));
        assert_eq!(keys.handle(10, 13, CMD | OTHER_MODIFIERS), (false, None));
        keys.handle(10, 48, CMD);
        assert_eq!(keys.handle(10, 13, CMD), (false, None));
    }
    #[test]
    fn quick_press_release_and_keyup_are_paired() {
        let mut keys = Keys::default();
        assert_eq!(
            keys.handle(10, 48, CMD),
            (true, Some(Action::Cycle(Mode::AllWindows, false)))
        );
        assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
        assert_eq!(keys.handle(11, 48, 0), (true, None));
        assert_eq!(keys.handle(12, 55, 0), (false, None));
    }

    #[test]
    fn escape_never_commits_and_other_shortcuts_pass_through() {
        let mut keys = Keys::default();
        assert_eq!(keys.handle(10, 48, CMD | OTHER_MODIFIERS), (false, None));
        assert_eq!(
            keys.handle(10, 50, CMD | SHIFT),
            (true, Some(Action::Cycle(Mode::AppWindows, true)))
        );
        assert_eq!(keys.handle(10, 53, CMD), (true, Some(Action::Cancel)));
        assert_eq!(keys.handle(12, 55, 0), (false, None));
        assert_eq!(keys.handle(11, 53, 0), (true, None));
    }
}

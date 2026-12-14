use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::ptr;
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use objc::{class, msg_send, sel, sel_impl};
use serde::{Deserialize, Serialize};

use crate::{Event, STOP, input::Action, model::Mode};
use std::sync::atomic::Ordering;

type Handle = *mut c_void;
const SIGNATURE: u32 = u32::from_be_bytes(*b"tiny");
const CMD: u64 = 1 << 20;
const CARBON_CMD: u32 = 1 << 8;
const CARBON_SHIFT: u32 = 1 << 9;
const NOT_HANDLED: i32 = -9874;

#[repr(C)]
#[derive(Default)]
struct HotkeyId {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetEventDispatcherTarget() -> Handle;
    fn InstallEventHandler(
        target: Handle,
        handler: extern "C" fn(Handle, Handle, Handle) -> i32,
        count: usize,
        types: *const EventType,
        data: Handle,
        result: *mut Handle,
    ) -> i32;
    fn RemoveEventHandler(handler: Handle) -> i32;
    fn RegisterEventHotKey(
        key: u32,
        modifiers: u32,
        id: HotkeyId,
        target: Handle,
        options: u32,
        result: *mut Handle,
    ) -> i32;
    fn UnregisterEventHotKey(key: Handle) -> i32;
    fn GetEventKind(event: Handle) -> u32;
    fn GetEventParameter(
        event: Handle,
        name: u32,
        kind: u32,
        actual_kind: *mut u32,
        size: usize,
        actual_size: *mut usize,
        data: Handle,
    ) -> i32;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state: i32) -> u64;
}

fn action(id: u32) -> Option<Action> {
    match id {
        1 | 2 => Some(Action::Cycle(Mode::AllWindows, id == 2)),
        3 | 4 => Some(Action::Cycle(Mode::AppWindows, id == 4)),
        10..=13 => Some(Action::Cancel),
        14..=17 => Some(Action::Confirm),
        _ => None,
    }
}

#[derive(Default)]
struct Hold {
    active: bool,
    repeating: Option<(u32, Instant)>,
}

impl Hold {
    fn press(&mut self, id: u32, now: Instant, delay: Duration) -> Option<Action> {
        let action = action(id)?;
        self.active = matches!(action, Action::Cycle(..));
        self.repeating = self.active.then_some((id, now + delay));
        Some(action)
    }

    fn release(&mut self, id: u32) {
        if self.repeating.is_some_and(|(held, _)| held == id) {
            self.repeating = None;
        }
    }

    fn poll(&mut self, flags: u64, now: Instant, interval: Duration) -> Option<Action> {
        if self.active && flags & CMD == 0 {
            self.cancel();
            return Some(Action::Commit);
        }
        if let Some((id, due)) = self.repeating
            && now >= due
        {
            self.repeating = Some((id, now + interval));
            return action(id);
        }
        None
    }

    fn cancel(&mut self) {
        self.active = false;
        self.repeating = None;
    }
}

struct State {
    sender: SyncSender<Event>,
    hold: Hold,
    delay: Duration,
    interval: Duration,
}

impl State {
    fn send(&self, action: Action) {
        if self.sender.try_send(Event::Input(action)).is_err() {
            eprintln!("tiny-switcher: registered hotkey queue full or closed; stopping");
            STOP.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self) {
        if let Some(action) = self.hold.poll(
            unsafe { CGEventSourceFlagsState(0) },
            Instant::now(),
            self.interval,
        ) {
            self.send(action);
        }
    }
}

extern "C" fn handler(_: Handle, event: Handle, data: Handle) -> i32 {
    let mut id = HotkeyId::default();
    let status = unsafe {
        GetEventParameter(
            event,
            u32::from_be_bytes(*b"----"),
            u32::from_be_bytes(*b"hkid"),
            ptr::null_mut(),
            size_of::<HotkeyId>(),
            ptr::null_mut(),
            (&mut id as *mut HotkeyId).cast(),
        )
    };
    if status != 0 {
        eprintln!("tiny-switcher: cannot decode registered hotkey: OSStatus {status}");
        return NOT_HANDLED;
    }
    if id.signature != SIGNATURE || action(id.id).is_none() {
        return NOT_HANDLED;
    }
    // Carbon dispatch and this boxed state are confined to the AppKit main thread.
    let state = unsafe { &mut *data.cast::<State>() };
    if unsafe { GetEventKind(event) } == 5 {
        if let Some(action) = state.hold.press(id.id, Instant::now(), state.delay) {
            state.send(action);
        }
        // A quick press/release may both precede main-thread delivery.
        state.poll();
    } else {
        state.hold.release(id.id);
    }
    0
}

pub struct Hotkeys {
    state: Option<Box<State>>,
    handler: Handle,
    switching: Vec<Handle>,
    controls: Vec<Handle>,
    guard: Guard,
}

impl Hotkeys {
    pub fn start(sender: SyncSender<Event>) -> Result<Self> {
        let guard = Guard::start()?;
        let delay: f64 = unsafe { msg_send![class!(NSEvent), keyRepeatDelay] };
        let interval: f64 = unsafe { msg_send![class!(NSEvent), keyRepeatInterval] };
        ensure!(
            delay.is_finite() && delay > 0.0 && interval.is_finite() && interval > 0.0,
            "macOS returned invalid keyboard repeat timing"
        );
        let mut state = Box::new(State {
            sender,
            hold: Hold::default(),
            delay: Duration::from_secs_f64(delay),
            interval: Duration::from_secs_f64(interval),
        });
        let mut result = Self {
            handler: ptr::null_mut(),
            switching: Vec::new(),
            controls: Vec::new(),
            guard,
            state: None,
        };
        let types = [
            EventType {
                class: u32::from_be_bytes(*b"keyb"),
                kind: 5,
            },
            EventType {
                class: u32::from_be_bytes(*b"keyb"),
                kind: 6,
            },
        ];
        let status = unsafe {
            InstallEventHandler(
                GetEventDispatcherTarget(),
                handler,
                types.len(),
                types.as_ptr(),
                (&mut *state as *mut State).cast(),
                &mut result.handler,
            )
        };
        result.state = Some(state);
        ensure!(
            status == 0,
            "Cannot install Carbon hotkey handler: OSStatus {status}"
        );
        for (id, key, modifiers) in [
            (1, 48, CARBON_CMD),
            (2, 48, CARBON_CMD | CARBON_SHIFT),
            (3, 50, CARBON_CMD),
            (4, 50, CARBON_CMD | CARBON_SHIFT),
        ] {
            result.switching.push(register(id, key, modifiers)?);
        }
        Ok(result)
    }

    pub fn poll(&mut self, overlay_open: bool) -> Result<()> {
        ensure!(
            self.guard.child.try_wait()?.is_none(),
            "Native shortcut restoration helper exited unexpectedly"
        );
        let state = self
            .state
            .as_mut()
            .context("Hotkey handler state is missing")?;
        state.poll();
        let controls_needed = overlay_open || state.hold.active;
        if controls_needed && self.controls.is_empty() {
            for (base, key) in [(10, 53), (14, 36)] {
                for (index, modifiers) in [0, CARBON_CMD, CARBON_SHIFT, CARBON_CMD | CARBON_SHIFT]
                    .into_iter()
                    .enumerate()
                {
                    self.controls
                        .push(register(base + index as u32, key, modifiers)?);
                }
            }
        } else if !controls_needed {
            unregister(&mut self.controls)?;
        }
        Ok(())
    }

    pub fn cancel(&mut self) {
        if let Some(state) = self.state.as_mut() {
            state.hold.cancel();
        }
    }
}

fn register(id: u32, key: u32, modifiers: u32) -> Result<Handle> {
    let mut result = ptr::null_mut();
    // WindowServer may not have applied symbolic-hotkey suppression yet.
    let mut status = 0;
    for attempt in 0..7 {
        status = unsafe {
            RegisterEventHotKey(
                key,
                modifiers,
                HotkeyId {
                    signature: SIGNATURE,
                    id,
                },
                GetEventDispatcherTarget(),
                0,
                &mut result,
            )
        };
        if status == 0 {
            return Ok(result);
        }
        if attempt < 6 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    anyhow::bail!("Cannot register hotkey key={key} modifiers={modifiers}: OSStatus {status}")
}

fn unregister(keys: &mut Vec<Handle>) -> Result<()> {
    while let Some(&key) = keys.last() {
        let status = unsafe { UnregisterEventHotKey(key) };
        ensure!(status == 0, "Cannot unregister hotkey: OSStatus {status}");
        keys.pop();
    }
    Ok(())
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        for keys in [&mut self.controls, &mut self.switching] {
            if let Err(error) = unregister(keys) {
                eprintln!("tiny-switcher: {error:#}");
            }
        }
        if !self.handler.is_null() {
            let status = unsafe { RemoveEventHandler(self.handler) };
            if status != 0 {
                eprintln!("tiny-switcher: cannot remove hotkey handler: OSStatus {status}");
                // A handler that could still run must not retain a dangling pointer.
                if let Some(state) = self.state.take() {
                    Box::leak(state);
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
enum GuardMessage {
    Ready,
}

struct Guard {
    child: Child,
}

impl Guard {
    fn start() -> Result<Self> {
        let child = Command::new(std::env::current_exe()?)
            .arg("--guard-hotkeys")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("Cannot start native shortcut restoration helper")?;
        let mut guard = Self { child };
        let stdout = guard
            .child
            .stdout
            .take()
            .context("Shortcut guard stdout missing")?;
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line)?;
        let _: GuardMessage = serde_json::from_str(&line)
            .context("Native shortcut restoration helper did not become ready")?;
        Ok(guard)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        match self.child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("tiny-switcher: shortcut restoration helper failed: {status}"),
            Err(error) => {
                eprintln!("tiny-switcher: cannot join shortcut restoration helper: {error}")
            }
        }
    }
}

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

pub fn guard_native_shortcuts() -> Result<()> {
    // The pipe, not a shared terminal signal, defines the parent's lifetime.
    for signal in [libc::SIGINT, libc::SIGTERM] {
        ensure!(
            unsafe { libc::signal(signal, libc::SIG_IGN) } != libc::SIG_ERR,
            "Cannot protect native shortcut restoration helper from signal {signal}"
        );
    }
    let _lock = crate::state_lock("hotkeys.lock")?;
    let mut native = NativeShortcuts::suppress()?;
    serde_json::to_writer(std::io::stdout(), &GuardMessage::Ready)?;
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
mod tests {
    use super::*;

    #[test]
    fn registered_shortcuts_route_both_modes_and_directions() {
        assert_eq!(action(1), Some(Action::Cycle(Mode::AllWindows, false)));
        assert_eq!(action(2), Some(Action::Cycle(Mode::AllWindows, true)));
        assert_eq!(action(3), Some(Action::Cycle(Mode::AppWindows, false)));
        assert_eq!(action(4), Some(Action::Cycle(Mode::AppWindows, true)));
        assert_eq!(action(99), None);
    }

    #[test]
    fn quick_release_commits_once_even_without_modifier_events() {
        let mut hold = Hold::default();
        let now = Instant::now();
        let interval = Duration::from_millis(30);
        assert_eq!(
            hold.press(1, now, interval),
            Some(Action::Cycle(Mode::AllWindows, false))
        );
        assert_eq!(hold.poll(0, now, interval), Some(Action::Commit));
        assert_eq!(hold.poll(0, now + interval, interval), None);
    }

    #[test]
    fn key_release_stops_repeat_but_command_release_commits() {
        let mut hold = Hold::default();
        let now = Instant::now();
        let interval = Duration::from_millis(30);
        hold.press(4, now, interval);
        assert_eq!(hold.poll(CMD, now, interval), None);
        assert_eq!(hold.poll(CMD, now + interval, interval), action(4));
        hold.release(3);
        assert_eq!(hold.poll(CMD, now + interval * 2, interval), action(4));
        hold.release(4);
        assert_eq!(hold.poll(CMD, now + interval * 3, interval), None);
        assert_eq!(
            hold.poll(0, now + interval * 4, interval),
            Some(Action::Commit)
        );
    }

    #[test]
    fn cancellation_does_not_commit_on_release_or_repeat() {
        for id in [10, 14] {
            let mut hold = Hold::default();
            let now = Instant::now();
            let interval = Duration::from_millis(30);
            hold.press(1, now, interval);
            assert_eq!(hold.press(id, now, interval), action(id));
            assert_eq!(hold.poll(0, now + interval, interval), None);
        }
    }

    #[test]
    fn restoration_preserves_original_states_and_retries_only_failures() {
        static CALLS: std::sync::Mutex<Vec<(i32, bool)>> = std::sync::Mutex::new(Vec::new());
        unsafe extern "C" fn set(id: i32, enabled: bool) -> i32 {
            let mut calls = CALLS.lock().unwrap();
            calls.push((id, enabled));
            if calls.len() == 1 { 1 } else { 0 }
        }
        let mut shortcuts = NativeShortcuts {
            set,
            original: vec![(1, true), (2, false)],
        };
        assert!(shortcuts.restore().is_err());
        assert_eq!(shortcuts.original, [(1, true)]);
        shortcuts.restore().unwrap();
        assert_eq!(*CALLS.lock().unwrap(), [(1, true), (2, false), (1, true)]);
        assert!(shortcuts.original.is_empty());
    }
}

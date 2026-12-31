use crate::model::CycleDirection;
use crate::model::InputSequence;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::SyncSender;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Result, anyhow};
use core_foundation_sys::base::CFRelease;
use core_foundation_sys::mach_port::{CFMachPortCreateRunLoopSource, CFMachPortRef};
use core_foundation_sys::runloop::*;
use core_graphics::sys::CGEventRef;

use crate::{
    Event, STOP,
    model::{Direction, Mode},
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static OVERLAY_OPEN: AtomicBool = AtomicBool::new(false);
static INPUT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub fn set_overlay_open(open: bool) {
    OVERLAY_OPEN.store(open, Ordering::Relaxed);
}

pub fn cancel_pending() {
    cancel_through(latest_sequence());
    set_overlay_open(false);
}

pub fn latest_sequence() -> InputSequence {
    InputSequence(INPUT_SEQUENCE.load(Ordering::SeqCst))
}

struct InputProgress {
    registered_cycle: AtomicU64,
    retired: AtomicU64,
    acknowledged: AtomicU64,
}

impl InputProgress {
    const fn new() -> Self {
        Self {
            registered_cycle: AtomicU64::new(0),
            retired: AtomicU64::new(0),
            acknowledged: AtomicU64::new(0),
        }
    }
}

fn with_progress<T>(operation: impl FnOnce(&InputProgress) -> T) -> T {
    #[cfg(not(test))]
    {
        static PROGRESS: InputProgress = InputProgress::new();
        operation(&PROGRESS)
    }
    #[cfg(test)]
    {
        // Each parallel test drives its own event loop, but UI producers still
        // need to allocate sequences from the same counter as their consumer.
        thread_local! {
            static PROGRESS: InputProgress = const { InputProgress::new() };
        }
        PROGRESS.with(operation)
    }
}

pub fn cancel_through(sequence: InputSequence) {
    acknowledge_cycle(sequence);
    retire_through(sequence);
}

pub fn retire_through(sequence: InputSequence) {
    with_progress(|progress| progress.retired.fetch_max(sequence.0, Ordering::SeqCst));
}

pub fn cancelled_through() -> InputSequence {
    InputSequence(with_progress(|progress| {
        progress.retired.load(Ordering::SeqCst)
    }))
}

pub fn note_registered_cycle(sequence: InputSequence) {
    with_progress(|progress| {
        progress
            .registered_cycle
            .store(sequence.0, Ordering::SeqCst)
    });
}

pub fn acknowledge_cycle(sequence: InputSequence) {
    with_progress(|progress| {
        progress
            .acknowledged
            .fetch_max(sequence.0, Ordering::SeqCst)
    });
}

pub fn next_sequence() -> Result<InputSequence> {
    INPUT_SEQUENCE
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
            value.checked_add(1)
        })
        .map(|previous| InputSequence(previous + 1))
        .map_err(|_| anyhow!("Input sequence exhausted"))
}

pub(crate) const CMD: u64 = 1 << 20;
pub(crate) const SHIFT: u64 = 1 << 17;
const OTHER_MODIFIERS: u64 = (1 << 18) | (1 << 19);
const LEFT_DOWN: u32 = 1;
const MOUSE_EVENT_NUMBER: u32 = 0;
const RIGHT_DOWN: u32 = 3;
const OTHER_DOWN: u32 = 25;
const MOUSE_DOWN_MASK: u64 = (1 << LEFT_DOWN) | (1 << RIGHT_DOWN) | (1 << OTHER_DOWN);
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const KEY_AUTOREPEAT: u32 = 8;
const KEY_CODE: u32 = 9;
const TAP_TIMEOUT: u32 = 0xffff_fffe;
const TAP_DISABLED: u32 = 0xffff_ffff;

pub mod key {
    pub const W: i64 = 13;
    pub const RETURN: i64 = 36;
    pub const TAB: i64 = 48;
    pub const GRAVE: i64 = 50;
    pub const ESCAPE: i64 = 53;
    pub const LEFT: i64 = 123;
    pub const RIGHT: i64 = 124;
    pub const DOWN: i64 = 125;
    pub const UP: i64 = 126;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Cycle(Mode, CycleDirection),
    Navigate(Direction),
    Commit,
    Cancel,
    CloseRequested,
    CloseSelected,
    Confirm,
}

unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
}

#[derive(Clone, Copy, Debug)]
pub struct Input {
    pub action: Action,
    pub close_pid: Option<i32>,
    pub sequence: InputSequence,
    pub pressed_at: Instant,
    pub uptime_ns: u64,
}

impl Input {
    pub fn new(action: Action) -> Result<Self> {
        Ok(Self::at_press(action, next_sequence()?))
    }

    fn at_press(action: Action, sequence: InputSequence) -> Self {
        Self {
            action,
            close_pid: None,
            sequence,
            pressed_at: Instant::now(),
            uptime_ns: unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) },
        }
    }

    pub fn is_cancelled(self) -> bool {
        self.sequence <= cancelled_through()
    }

    pub(crate) fn with_event_time(mut self, event_ns: u64) -> Self {
        // Untimed Cmd-W events keep the uptime sampled at input, not at queue replay.
        if self.action == Action::Confirm || (self.action == Action::CloseSelected && event_ns != 0)
        {
            self.uptime_ns = event_ns;
        }
        self
    }
}

#[derive(Default)]
struct Keys {
    active: bool,
    release_pending: bool,
    awaiting_open: bool,
    overlay_open: bool,
    swallowed: HashSet<i64>,
    forwarded: HashSet<i64>,
    repeating: HashMap<i64, InputSequence>,
    retired_keys: HashSet<i64>,
    latest_cycle: InputSequence,
    cancelled_through: InputSequence,
}

impl Keys {
    fn retire_repeats(&mut self) {
        self.retired_keys.extend(self.repeating.keys().copied());
        self.repeating.clear();
    }

    fn recover(&mut self, down: impl Fn(i64) -> bool) {
        self.active = false;
        self.awaiting_open = false;
        self.overlay_open = false;
        self.latest_cycle = InputSequence::default();
        self.swallowed.retain(|key| down(*key));
        self.forwarded.retain(|key| down(*key));
        self.retire_repeats();
        self.retired_keys.retain(|key| down(*key));
    }

    fn input(&mut self, action: Action) -> Result<Input> {
        let key = match action {
            Action::Cycle(Mode::AllWindows, _) => key::TAB,
            Action::Cycle(Mode::AppWindows, _) => key::GRAVE,
            Action::Navigate(Direction::Left) => key::LEFT,
            Action::Navigate(Direction::Right) => key::RIGHT,
            Action::Navigate(Direction::Down) => key::DOWN,
            Action::Navigate(Direction::Up) => key::UP,
            _ => return Input::new(action),
        };
        let origin = self.repeating.entry(key).or_default();
        if *origin != InputSequence::default() {
            return Ok(Input::at_press(action, *origin));
        }
        let input = Input::new(action)?;
        *origin = input.sequence;
        if matches!(action, Action::Cycle(..)) {
            self.latest_cycle = input.sequence;
        }
        Ok(input)
    }

    fn acknowledge_cycle(&mut self, sequence: InputSequence) {
        if self.latest_cycle <= sequence {
            self.awaiting_open = false;
        }
    }

    fn sync_progress(&mut self) {
        with_progress(|progress| {
            self.retire_through(InputSequence(progress.retired.load(Ordering::SeqCst)));
            let registered = progress.registered_cycle.load(Ordering::SeqCst);
            let acknowledged = progress.acknowledged.load(Ordering::SeqCst);
            self.acknowledge_cycle(InputSequence(acknowledged));
            // The tap can resume mid-discovery. Carbon still owns the release.
            self.awaiting_open |= registered > acknowledged;
        });
    }

    fn retire_through(&mut self, sequence: InputSequence) {
        if sequence > self.cancelled_through {
            self.repeating.retain(|key, origin| {
                if *origin <= sequence {
                    self.retired_keys.insert(*key);
                    return false;
                }
                true
            });
            if self.latest_cycle <= sequence {
                self.active = false;
            }
            self.cancelled_through = sequence;
        }
    }

    fn swallow(&mut self, key: i64) {
        if !self.forwarded.contains(&key) {
            self.swallowed.insert(key);
        }
    }

    fn set_overlay_open(&mut self, open: bool) {
        self.overlay_open = open;
    }

    fn suppresses_input(&self) -> bool {
        self.overlay_open || self.awaiting_open
    }

    fn release(&mut self, key: i64) -> bool {
        self.forwarded.remove(&key);
        self.repeating.remove(&key);
        self.retired_keys.remove(&key);
        self.swallowed.remove(&key)
    }

    fn handle_event(
        &mut self,
        kind: u32,
        key: i64,
        flags: u64,
        autorepeat: bool,
    ) -> (bool, Option<Action>) {
        if kind == KEY_DOWN && !autorepeat {
            // A physical press supersedes a release missed while the tap was asleep.
            self.release(key);
        } else if kind == KEY_DOWN && key == key::W && self.suppresses_input() {
            self.swallow(key);
            return (true, None);
        }
        self.handle(kind, key, flags)
    }

    fn poll_release(&mut self, command_down: bool) -> Option<Action> {
        if !self.active || command_down {
            self.release_pending = false;
        } else if self.release_pending {
            return self.handle(FLAGS_CHANGED, 0, 0).1;
        } else {
            self.release_pending = true;
        }
        None
    }

    fn handle(&mut self, kind: u32, key: i64, flags: u64) -> (bool, Option<Action>) {
        if kind == KEY_UP {
            return (self.release(key), None);
        }
        if kind == FLAGS_CHANGED && flags & CMD == 0 && self.active {
            self.retire_repeats();
            self.active = false;
            return (false, Some(Action::Commit));
        }
        if kind != KEY_DOWN {
            return (false, None);
        }
        if self.retired_keys.contains(&key)
            || (!self.suppresses_input()
                && (self.swallowed.contains(&key) || self.repeating.contains_key(&key)))
        {
            return (true, None);
        }
        if matches!(key, key::ESCAPE | key::RETURN) && self.suppresses_input() {
            if self.swallowed.contains(&key) || self.forwarded.contains(&key) {
                return (true, None);
            }
            // The overlay can still be open when the next held shortcut repeats.
            self.retire_repeats();
            self.active = false;
            self.swallow(key);
            let action = if key == key::ESCAPE {
                Action::Cancel
            } else {
                Action::Confirm
            };
            return (true, Some(action));
        }
        if key == key::W && flags & CMD != 0 && flags & (SHIFT | OTHER_MODIFIERS) == 0 {
            if self.suppresses_input() {
                if self.swallowed.contains(&key) || self.forwarded.contains(&key) {
                    return (true, None);
                }
                self.swallow(key);
                return (true, Some(Action::CloseSelected));
            }
            self.forwarded.insert(key);
            return (false, Some(Action::CloseRequested));
        }
        if flags & CMD != 0 && flags & OTHER_MODIFIERS == 0 && matches!(key, key::TAB | key::GRAVE)
        {
            if !self.active {
                // Arrows may have arrived while the previous overlay was dismissing.
                self.retire_repeats();
            }
            self.active = true;
            self.release_pending = false;
            self.awaiting_open = true;
            self.repeating.entry(key).or_default();
            self.swallow(key);
            return (
                true,
                Some(Action::Cycle(
                    if key == key::TAB {
                        Mode::AllWindows
                    } else {
                        Mode::AppWindows
                    },
                    CycleDirection::from_shift(flags & SHIFT != 0),
                )),
            );
        }
        if self.suppresses_input() {
            self.swallow(key);
            let direction = match key {
                key::LEFT => Some(Direction::Left),
                key::RIGHT => Some(Direction::Right),
                key::DOWN => Some(Direction::Down),
                key::UP => Some(Direction::Up),
                _ => None,
            };
            if direction.is_some() {
                if self.forwarded.contains(&key) {
                    return (true, None);
                }
                self.repeating.entry(key).or_default();
            }
            return (true, direction.map(Action::Navigate));
        }
        self.forwarded.insert(key);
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
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetTimestamp(event: CGEventRef) -> u64;
    fn CGEventGetUnflippedLocation(event: CGEventRef) -> core_graphics::geometry::CGPoint;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
}

#[repr(C)]
struct MachTimebase {
    numer: u32,
    denom: u32,
}

impl MachTimebase {
    fn read() -> Result<Self> {
        unsafe extern "C" {
            fn mach_timebase_info(info: *mut MachTimebase) -> i32;
        }
        let mut info = Self { numer: 0, denom: 0 };
        let status = unsafe { mach_timebase_info(&mut info) };
        anyhow::ensure!(
            status == 0 && info.numer != 0 && info.denom != 0,
            "Cannot obtain Mach timebase: {status}"
        );
        Ok(info)
    }

    fn uptime_ns(&self, ticks: u64) -> Result<u64> {
        let ns = u128::from(ticks) * u128::from(self.numer) / u128::from(self.denom);
        Ok(u64::try_from(ns)?)
    }
}

struct TapState {
    timebase: MachTimebase,
    keys: Keys,
    sender: SyncSender<Event>,
    tap: CFMachPortRef,
}

impl TapState {
    fn report(&self, error: anyhow::Error) -> Result<()> {
        self.sender
            .try_send(Event::TapDiagnostic(error))
            .map_err(|_| anyhow!("Cannot queue event tap diagnostic"))
    }

    fn send(&mut self, action: Action, event_ticks: u64) -> Result<()> {
        let mut input = self.keys.input(action)?;
        if matches!(action, Action::Confirm | Action::CloseSelected) {
            // HID key timestamps are Mach ticks; Swift reports CLOCK_UPTIME_RAW in ns.
            input = input.with_event_time(self.timebase.uptime_ns(event_ticks)?);
        }
        if action == Action::CloseRequested {
            match crate::native::foreground_pid_at_press() {
                Ok(pid) => input.close_pid = Some(pid),
                Err(error) => self.report(error.context("skipping Cmd-W handoff"))?,
            }
        }
        self.sender
            .try_send(Event::Input(input))
            .map_err(|error| anyhow!("Input queue full or closed: {error}"))
    }
}

extern "C" fn callback(
    _: *mut c_void,
    kind: u32,
    event: CGEventRef,
    info: *mut c_void,
) -> CGEventRef {
    // The box outlives the tap and is accessed only on its dedicated run-loop thread.
    let state = unsafe { &mut *info.cast::<TapState>() };
    if matches!(kind, TAP_TIMEOUT | TAP_DISABLED) {
        const HID_SYSTEM_STATE: i32 = 1;
        state.keys.recover(|key| {
            u16::try_from(key)
                .is_ok_and(|code| unsafe { CGEventSourceKeyState(HID_SYSTEM_STATE, code) })
        });
        if let Err(error) = state.send(Action::Cancel, 0).and_then(|_| {
            state.report(anyhow!(
                "event tap disabled; cancelling selection and re-enabling"
            ))
        }) {
            crate::app::fail(error);
            return event;
        }
        unsafe { CGEventTapEnable(state.tap, true) };
        return event;
    }
    if event.is_null() {
        return event;
    }
    if (1_u64.checked_shl(kind).unwrap_or(0) & MOUSE_DOWN_MASK) != 0 {
        let interaction = if kind == LEFT_DOWN {
            match next_sequence() {
                Ok(sequence) => unsafe {
                    Event::LeftDown(
                        sequence,
                        CGEventGetTimestamp(event),
                        CGEventGetIntegerValueField(event, MOUSE_EVENT_NUMBER),
                        CGEventGetUnflippedLocation(event),
                    )
                },
                Err(error) => {
                    crate::app::fail(error);
                    return event;
                }
            }
        } else {
            Event::UserInteraction
        };
        if state.sender.try_send(interaction).is_err() {
            crate::app::fail(anyhow!("cannot queue user interaction"));
        }
        return event;
    }
    // Observe the acknowledged prepare before reading its overlay visibility.
    state.keys.sync_progress();
    state
        .keys
        .set_overlay_open(OVERLAY_OPEN.load(Ordering::Relaxed));
    let key = unsafe { CGEventGetIntegerValueField(event, KEY_CODE) };
    let autorepeat =
        kind == KEY_DOWN && unsafe { CGEventGetIntegerValueField(event, KEY_AUTOREPEAT) } != 0;
    let (absorb, action) =
        state
            .keys
            .handle_event(kind, key, unsafe { CGEventGetFlags(event) }, autorepeat);
    if kind == KEY_DOWN
        && !absorb
        && action.is_none()
        && state.sender.try_send(Event::UserInteraction).is_err()
    {
        crate::app::fail(anyhow!("cannot queue user interaction"));
    }
    if let Some(action) = action
        && let Err(error) = state.send(action, unsafe { CGEventGetTimestamp(event) })
    {
        crate::app::fail(error);
        unsafe { CGEventTapEnable(state.tap, false) };
        return event;
    }
    if absorb { ptr::null_mut() } else { event }
}

pub fn start(sender: SyncSender<Event>) -> Result<Option<JoinHandle<()>>> {
    let timebase = MachTimebase::read()?;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || unsafe {
        let mut state = Box::new(TapState {
            timebase,
            keys: Keys::default(),
            sender,
            tap: ptr::null_mut(),
        });
        let tap = CGEventTapCreate(
            0,
            0,
            0,
            MOUSE_DOWN_MASK | (1 << KEY_DOWN) | (1 << KEY_UP) | (1 << FLAGS_CHANGED),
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
                // Secure Input can begin between a consumed chord and its release.
                state.keys.retire_through(cancelled_through());
                if state.keys.active
                    && let Some(action) = state.keys.poll_release(crate::hotkeys::command_down())
                    && let Err(error) = state.send(action, 0)
                {
                    crate::app::fail(error);
                    break;
                }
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
#[path = "../../tests/src/input.rs"]
mod tests;

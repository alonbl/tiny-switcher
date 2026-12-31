use crate::model::CycleDirection;
use crate::model::InputSequence;
use std::ffi::c_void;
use std::ptr;
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use crate::hotkey_process::Guard;
use anyhow::{Context, Result, ensure};
use objc::{class, msg_send, sel, sel_impl};

use crate::{
    Event,
    input::{Action, CMD, Input, SHIFT, key},
    model::{Direction, Mode},
};

type Handle = *mut c_void;
const SIGNATURE: u32 = u32::from_be_bytes(*b"tiny");
const CARBON_CMD: u32 = 1 << 8;
const CARBON_SHIFT: u32 = 1 << 9;
const NOT_HANDLED: i32 = -9874;
const PRESSED: u32 = 5;
const RELEASED: u32 = 6;
const SWITCHES: [(i64, Mode, CycleDirection); 4] = [
    (key::TAB, Mode::AllWindows, CycleDirection::Forward),
    (key::TAB, Mode::AllWindows, CycleDirection::Reverse),
    (key::GRAVE, Mode::AppWindows, CycleDirection::Forward),
    (key::GRAVE, Mode::AppWindows, CycleDirection::Reverse),
];
const FIRST_CONTROL: u32 = 10;
const MODIFIERS: [u32; 4] = [0, CARBON_CMD, CARBON_SHIFT, CARBON_CMD | CARBON_SHIFT];
const CONTROLS: [(i64, Action); 6] = [
    (key::ESCAPE, Action::Cancel),
    (key::RETURN, Action::Confirm),
    (key::LEFT, Action::Navigate(Direction::Left)),
    (key::RIGHT, Action::Navigate(Direction::Right)),
    (key::DOWN, Action::Navigate(Direction::Down)),
    (key::UP, Action::Navigate(Direction::Up)),
];
const CLOSE_SELECTED: u32 = FIRST_CONTROL + (CONTROLS.len() * MODIFIERS.len()) as u32;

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
    fn GetEventTime(event: Handle) -> f64;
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

pub fn command_down() -> bool {
    unsafe { CGEventSourceFlagsState(0) & CMD != 0 }
}

fn action(id: u32) -> Option<Action> {
    if id == CLOSE_SELECTED {
        return Some(Action::CloseSelected);
    }
    if id < FIRST_CONTROL {
        let &(_, mode, direction) = SWITCHES.get(id.checked_sub(1)? as usize)?;
        return Some(Action::Cycle(mode, direction));
    }
    CONTROLS
        .get((id - FIRST_CONTROL) as usize / MODIFIERS.len())
        .map(|&(_, action)| action)
}

#[derive(Default)]
struct Hold {
    active: bool,
    repeating: Option<(u32, Instant)>,
    latest_cycle: InputSequence,
}

impl Hold {
    fn press(&mut self, id: u32, now: Instant, delay: Duration) -> Option<Action> {
        let action = action(id)?;
        match action {
            Action::Cycle(..) | Action::CloseSelected => self.active = true,
            // Command variants have odd IDs; the selection may have begun through the tap.
            Action::Navigate(_) => self.active |= id % 2 == 1,
            _ => self.cancel(),
        }
        self.repeating =
            matches!(action, Action::Cycle(..) | Action::Navigate(_)).then_some((id, now + delay));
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
            return action(id).map(|action| match action {
                Action::Cycle(mode, _) => {
                    Action::Cycle(mode, CycleDirection::from_shift(flags & SHIFT != 0))
                }
                other => other,
            });
        }
        None
    }

    fn cancel(&mut self) {
        self.active = false;
        self.repeating = None;
    }

    fn finish_input(&mut self, input: Input) {
        if matches!(input.action, Action::Cancel | Action::Confirm) {
            // Polling may already have queued a repeat behind this terminal event.
            if input.action == Action::Confirm {
                // Return can wait behind discovery; the tap must still suppress typing.
                crate::input::retire_through(input.sequence);
            } else {
                crate::input::cancel_through(input.sequence);
            }
            if input.sequence >= self.latest_cycle {
                self.cancel();
            }
        }
    }
}

struct State {
    sender: SyncSender<Event>,
    hold: Hold,
    latest_input: Option<Input>,
    delay: Duration,
    interval: Duration,
}

impl State {
    fn press(&mut self, id: u32, now: Instant, event_ns: u64) {
        if let Some(action) = self.hold.press(id, now, self.delay) {
            self.send(action, Some(event_ns));
        }
    }

    fn send(&mut self, action: Action, event_ns: Option<u64>) {
        let input = if let Some(time) = event_ns {
            Input::new(action).map(|input| input.with_event_time(time))
        } else {
            self.latest_input
                .map(|input| Input { action, ..input })
                .ok_or_else(|| anyhow::anyhow!("Hotkey poll has no originating press"))
        };
        let input = match input {
            Ok(input) => input,
            Err(error) => {
                crate::app::fail(error);
                return;
            }
        };
        if event_ns.is_some() && matches!(action, Action::Cycle(..)) {
            self.hold.latest_cycle = input.sequence;
            crate::input::note_registered_cycle(input.sequence);
        }
        self.latest_input = Some(input);
        if self.sender.try_send(Event::Input(input)).is_err() {
            crate::app::fail(anyhow::anyhow!("Registered hotkey queue full or closed"));
        }
    }

    fn poll(&mut self) {
        self.poll_at(
            unsafe { CGEventSourceFlagsState(0) },
            Instant::now(),
            crate::input::cancelled_through(),
        );
    }

    fn poll_at(&mut self, flags: u64, now: Instant, cancelled_through: InputSequence) {
        if self
            .latest_input
            .is_some_and(|input| input.sequence <= cancelled_through)
        {
            self.hold.cancel();
        }
        if let Some(action) = self.hold.poll(flags, now, self.interval) {
            self.send(action, None);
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
    if unsafe { GetEventKind(event) } == PRESSED {
        let event_ns = (unsafe { GetEventTime(event) } * 1_000_000_000.0) as u64;
        state.press(id.id, Instant::now(), event_ns);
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
    guard: Option<Guard>,
}

impl Hotkeys {
    pub(super) fn without_registrations(guard: Guard) -> Self {
        Self {
            handler: ptr::null_mut(),
            switching: Vec::new(),
            controls: Vec::new(),
            guard: Some(guard),
            state: None,
        }
    }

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
            latest_input: None,
            delay: Duration::from_secs_f64(delay),
            interval: Duration::from_secs_f64(interval),
        });
        let mut result = Self::without_registrations(guard);
        let types = [
            EventType {
                class: u32::from_be_bytes(*b"keyb"),
                kind: PRESSED,
            },
            EventType {
                class: u32::from_be_bytes(*b"keyb"),
                kind: RELEASED,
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
        for (index, (key, _, direction)) in SWITCHES.into_iter().enumerate() {
            let modifiers = CARBON_CMD
                | if direction == CycleDirection::Reverse {
                    CARBON_SHIFT
                } else {
                    0
                };
            result
                .switching
                .push(register(index as u32 + 1, key.try_into()?, modifiers)?);
        }
        Ok(result)
    }

    pub fn poll(&mut self, overlay_open: bool) -> Result<()> {
        self.guard
            .as_mut()
            .context("Hotkeys already shut down")?
            .check_running()?;
        let state = self
            .state
            .as_mut()
            .context("Hotkey handler state is missing")?;
        state.poll();
        let controls_needed = overlay_open || state.hold.active;
        if controls_needed && self.controls.is_empty() {
            self.controls
                .push(register(CLOSE_SELECTED, key::W.try_into()?, CARBON_CMD)?);
            for (control, (key, _)) in CONTROLS.into_iter().enumerate() {
                let base = FIRST_CONTROL + (control * MODIFIERS.len()) as u32;
                for (index, modifiers) in MODIFIERS.into_iter().enumerate() {
                    self.controls
                        .push(register(base + index as u32, key.try_into()?, modifiers)?);
                }
            }
        } else if !controls_needed {
            state.hold.cancel();
            unregister(&mut self.controls)?;
        }
        Ok(())
    }
}

pub(crate) trait GestureControl {
    fn cancel(&mut self);
    fn finish_input(&mut self, input: Input);
}

impl GestureControl for Hotkeys {
    fn cancel(&mut self) {
        if let Some(state) = self.state.as_mut() {
            state.hold.cancel();
        }
    }

    fn finish_input(&mut self, input: Input) {
        if let Some(state) = self.state.as_mut() {
            state.hold.finish_input(input);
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
        unregister_key(key)?;
        keys.pop();
    }
    Ok(())
}

fn unregister_key(key: Handle) -> Result<()> {
    let status = unsafe { UnregisterEventHotKey(key) };
    ensure!(status == 0, "Cannot unregister hotkey: OSStatus {status}");
    Ok(())
}

impl Hotkeys {
    pub fn shutdown(&mut self) -> Result<()> {
        let Some(mut guard) = self.guard.take() else {
            return Ok(());
        };
        let mut failures = Vec::new();
        for keys in [&mut self.controls, &mut self.switching] {
            for key in keys.drain(..).rev() {
                if let Err(error) = unregister_key(key) {
                    failures.push(error.to_string());
                }
            }
        }
        if !self.handler.is_null() {
            let status = unsafe { RemoveEventHandler(self.handler) };
            if status != 0 {
                failures.push(format!("Cannot remove hotkey handler: OSStatus {status}"));
                // A handler that could still run must not retain a dangling pointer.
                if let Some(state) = self.state.take() {
                    Box::leak(state);
                }
            }
        }
        if let Err(error) = guard.shutdown() {
            failures.push(format!("{error:#}"));
        }
        ensure!(failures.is_empty(), "{}", failures.join("; "));
        Ok(())
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        if let Err(error) = self.shutdown() {
            eprintln!("tiny-switcher: {error:#}");
        }
    }
}

#[cfg(test)]
#[path = "../../tests/src/hotkeys.rs"]
mod tests;

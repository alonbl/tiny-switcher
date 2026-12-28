use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use accessibility_sys::*;
use anyhow::{Context, Result, ensure};
use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use core_foundation_sys::base::{CFRelease, CFRetain};
use core_foundation_sys::runloop::*;
use core_foundation_sys::string::CFStringRef;
use objc::declare::ClassDecl;
use objc::runtime::{BOOL, Object, Sel, YES};
use objc::{msg_send, sel, sel_impl};

use super::accessibility::AxFailure;
use super::{
    Element, Id, OwnedCf, ax_result, class, focused_window_id, frontmost, string, workspace,
};
use crate::{Event, STOP, emit, model::WindowKey};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Change {
    State,
    Revalidate,
    Document,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Recovery {
    None,
    Focus,
    Inventory,
    Window(Change),
}

#[derive(Default)]
struct ChangedWindows {
    pending: HashMap<WindowKey, Change>,
    queue: VecDeque<WindowKey>,
}

// AX callbacks and the reconciliation cursor both run on the owning run loop.
thread_local! {
    static CHANGED: RefCell<ChangedWindows> = RefCell::default();
}

pub(super) fn next_changed() -> Option<(WindowKey, Change)> {
    CHANGED.with_borrow_mut(|changes| {
        let key = changes.queue.pop_front()?;
        Some((key, changes.pending.remove(&key)?))
    })
}

pub(super) fn reset_changes() {
    CHANGED.with_borrow_mut(|changes| *changes = ChangedWindows::default());
}

// AX returns this opaque registration value unchanged, even when the element
// has been destroyed. It contains only the two 32-bit IDs, never a reference.
fn window_context(key: WindowKey) -> *mut c_void {
    ptr::without_provenance_mut(((key.pid as usize) << 32) | key.id as usize)
}

fn mark_changed(context: *mut c_void, name: &str) {
    let key = WindowKey {
        pid: (context.addr() >> 32) as i32,
        id: context.addr() as u32,
    };
    let change = match name {
        "AXWindowMiniaturized" | "AXWindowDeminiaturized" => Change::State,
        _ => Change::Document,
    };
    queue_changed(key, change);
}

pub(super) fn queue_changed(key: WindowKey, change: Change) {
    CHANGED.with_borrow_mut(|changes| {
        if let Some(pending) = changes.pending.get_mut(&key) {
            *pending = (*pending).max(change);
            return;
        }
        if changes.queue.len() >= 1024 {
            eprintln!("tiny-switcher: window notification queue full; stopping");
            STOP.store(true, Ordering::Relaxed);
            return;
        }
        changes.pending.insert(key, change);
        changes.queue.push_back(key);
    });
}

#[derive(Clone)]
pub(super) struct Subscriptions {
    pending: Vec<(&'static str, Option<AXError>)>,
    retry_at: Instant,
    cursor: usize,
}

impl Subscriptions {
    fn new(now: Instant) -> Self {
        Self {
            pending: [
                "AXFocusedWindowChanged",
                "AXMainWindowChanged",
                "AXWindowCreated",
            ]
            .into_iter()
            .map(|name| (name, None))
            .collect(),
            retry_at: now,
            cursor: 0,
        }
    }

    pub(super) fn window(now: Instant) -> Self {
        Self {
            pending: [
                "AXUIElementDestroyed",
                "AXTitleChanged",
                "AXWindowMiniaturized",
                "AXWindowDeminiaturized",
            ]
            .into_iter()
            .map(|name| (name, None))
            .collect(),
            retry_at: now,
            cursor: 0,
        }
    }

    fn step(
        &mut self,
        pid: i32,
        now: Instant,
        subscribe: impl FnOnce(&str) -> AXError,
    ) -> (bool, Recovery) {
        if self.pending.is_empty() || now < self.retry_at {
            return (false, Recovery::None);
        }
        let mut resync = Recovery::None;
        let (name, last_error) = &mut self.pending[self.cursor];
        let status = subscribe(name);
        if status == kAXErrorSuccess || status == kAXErrorNotificationAlreadyRegistered {
            if last_error.is_some() {
                eprintln!("tiny-switcher: PID {pid} subscription recovered: {name}");
                resync = match *name {
                    "AXFocusedWindowChanged" => Recovery::Focus,
                    "AXMainWindowChanged" | "AXWindowCreated" => Recovery::Inventory,
                    "AXWindowMiniaturized" | "AXWindowDeminiaturized" => {
                        Recovery::Window(Change::State)
                    }
                    _ => Recovery::Window(Change::Document),
                };
            }
            self.pending.remove(self.cursor);
        } else {
            if *last_error != Some(status) {
                eprintln!(
                    "tiny-switcher: PID {pid} cannot subscribe: {name}: Accessibility error {status}; will retry"
                );
                *last_error = Some(status);
            }
            self.cursor += 1;
        }
        let more = self.cursor < self.pending.len();
        if !more {
            self.cursor = 0;
            self.retry_at = now + Duration::from_secs(2);
        }
        (more, resync)
    }
}

pub(super) struct Observer {
    raw: AXObserverRef,
    subscriptions: Subscriptions,
    resync: FocusRecovery,
}

#[derive(Default)]
struct FocusRecovery {
    due: Option<Instant>,
    attempts: u8,
}

impl FocusRecovery {
    fn start(now: Instant) -> Self {
        Self {
            due: Some(now),
            attempts: 3,
        }
    }

    fn attempt<T>(&mut self, now: Instant, read: impl FnOnce() -> Result<T>) -> Option<Result<T>> {
        self.due.take_if(|due| *due <= now)?;
        let result = read();
        self.attempts -= 1;
        if result.is_err() {
            self.retry(now);
        }
        Some(result)
    }

    fn retry(&mut self, now: Instant) {
        if self.attempts > 0 {
            self.due = Some(now + Duration::from_secs(2));
        }
    }

    fn resolve(&mut self, now: Instant, pid: i32, identity: Result<u32>) -> Result<Option<u32>> {
        match identity {
            Err(error)
                if error.downcast_ref::<AxFailure>().is_some_and(|failure| {
                    failure.status == kAXErrorCannotComplete
                        || failure.status == kAXErrorInvalidUIElement
                }) =>
            {
                // Retry from AXFocusedWindow, not the potentially stale retained element.
                self.retry(now);
                Err(error)
            }
            other => Ok(focused_window_id(pid, other)),
        }
    }
}

impl Observer {
    fn subscribe(
        raw: AXObserverRef,
        element: &Element,
        name: &str,
        context: *mut c_void,
    ) -> AXError {
        let name = CFString::new(name);
        unsafe {
            AXObserverAddNotification(raw, element.raw(), name.as_concrete_TypeRef(), context)
        }
    }

    pub(super) fn retry_window(&self, window: &mut super::Window) -> bool {
        let now = Instant::now();
        let (more, change) = window
            .subscriptions
            .get_or_insert_with(|| Subscriptions::window(now))
            .step(window.key.pid, now, |name| {
                Self::subscribe(self.raw, &window.element, name, window_context(window.key))
            });
        if let Recovery::Window(change) = change {
            queue_changed(window.key, change);
        }
        more
    }

    pub(super) fn retry(&mut self, pid: i32, app: &Element) -> (bool, Recovery) {
        let (more, recovered) = self.subscriptions.step(pid, Instant::now(), |name| {
            Self::subscribe(self.raw, app, name, ptr::null_mut())
        });
        if recovered == Recovery::Focus {
            self.resync = FocusRecovery::start(Instant::now());
        }
        (more, recovered)
    }

    pub(super) fn cancel_recovery(&mut self) {
        self.resync = FocusRecovery::default();
    }

    pub(super) fn recover_focus(&mut self, pid: i32, app: &Element) -> Option<Element> {
        match self.resync.attempt(Instant::now(), || {
            if frontmost()? != Some(pid) {
                return Ok(None);
            }
            let window = app
                .attribute("AXFocusedWindow")?
                .map(Element::new)
                .transpose()?;
            if window.is_none() {
                emit(Event::Focus(pid, None));
            }
            Ok(window)
        })? {
            Ok(window) => return window,
            Err(error) => {
                eprintln!("tiny-switcher: focus after observer recovery PID {pid}: {error:#}")
            }
        }
        None
    }

    pub(super) fn report_recovered_focus(&mut self, pid: i32, window: &Element) {
        match frontmost() {
            Ok(Some(front)) if front == pid => {
                match self.resync.resolve(Instant::now(), pid, window.window_id()) {
                    Ok(id) => emit(Event::Focus(pid, id)),
                    Err(error) => {
                        eprintln!("tiny-switcher: focus identity for PID {pid}: {error:#}")
                    }
                }
            }
            Ok(_) => {}
            Err(error) => {
                self.resync.retry(Instant::now());
                eprintln!("tiny-switcher: frontmost app after observer recovery: {error:#}");
            }
        }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        unsafe {
            CFRunLoopRemoveSource(
                CFRunLoopGetCurrent(),
                AXObserverGetRunLoopSource(self.raw),
                kCFRunLoopCommonModes,
            );
            CFRelease(self.raw.cast());
        }
    }
}

unsafe extern "C" fn ax_notification(
    _: AXObserverRef,
    element: AXUIElementRef,
    notification: CFStringRef,
    context: *mut c_void,
) {
    let name = unsafe { CFString::wrap_under_get_rule(notification) }.to_string();
    if !context.is_null() {
        mark_changed(context, &name);
        return;
    }
    let mut pid = 0;
    if let Err(error) = ax_result(
        unsafe { AXUIElementGetPid(element, &mut pid) },
        "observer PID",
    ) {
        eprintln!("tiny-switcher: {error:#}");
        return;
    }
    if name == "AXFocusedWindowChanged" {
        match frontmost() {
            Ok(Some(front)) if front == pid => {
                let identity = Element::new(OwnedCf(unsafe { CFRetain(element.cast()) }))
                    .and_then(|element| element.window_id());
                emit(Event::Focus(pid, focused_window_id(pid, identity)));
                return;
            }
            Ok(_) => {}
            Err(error) => eprintln!("tiny-switcher: {error:#}"),
        }
    }
    emit(Event::Refresh(pid));
}

pub(super) fn observer(pid: i32, recovering: bool) -> Result<Observer> {
    let mut raw = ptr::null_mut();
    ax_result(
        unsafe { AXObserverCreate(pid, ax_notification, &mut raw) },
        "create AX observer",
    )?;
    ensure!(!raw.is_null(), "AXObserverCreate returned null");
    let observer = Observer {
        raw,
        subscriptions: Subscriptions::new(Instant::now()),
        resync: if recovering {
            FocusRecovery::start(Instant::now())
        } else {
            FocusRecovery::default()
        },
    };
    unsafe {
        CFRunLoopAddSource(
            CFRunLoopGetCurrent(),
            AXObserverGetRunLoopSource(raw),
            kCFRunLoopCommonModes,
        )
    };
    Ok(observer)
}

extern "C" fn workspace_notification(_: &Object, _: Sel, notification: Id) {
    unsafe {
        let name: Id = msg_send![notification, name];
        let name = string(name);
        match name.as_str() {
            "NSWorkspaceSessionDidResignActiveNotification"
            | "NSWorkspaceWillSleepNotification"
            | "NSWorkspaceScreensDidSleepNotification" => {
                eprintln!("tiny-switcher: workspace suspended ({name})");
                emit(Event::WorkspaceSuspended);
                return;
            }
            "NSWorkspaceSessionDidBecomeActiveNotification"
            | "NSWorkspaceDidWakeNotification"
            | "NSWorkspaceScreensDidWakeNotification" => {
                eprintln!("tiny-switcher: workspace resumed ({name})");
                emit(Event::WorkspaceResumed);
                return;
            }
            _ => {}
        }
        let info: Id = msg_send![notification, userInfo];
        let key = CFString::new("NSWorkspaceApplicationKey");
        let app: Id = msg_send![info, objectForKey: key.as_concrete_TypeRef() as Id];
        if app.is_null() {
            eprintln!("tiny-switcher: workspace notification has no application");
            return;
        }
        let pid: i32 = msg_send![app, processIdentifier];
        if name == "NSWorkspaceDidActivateApplicationNotification" {
            let bundle: Id = msg_send![app, bundleIdentifier];
            let login_window = !bundle.is_null() && string(bundle) == "com.apple.loginwindow";
            // Screen locking need not switch the user's session.
            if login_window {
                eprintln!("tiny-switcher: loginwindow activated; awaiting workspace recovery");
                emit(Event::WorkspaceSuspended);
            }
            let policy: isize = msg_send![app, activationPolicy];
            emit(Event::Activated {
                pid,
                regular: policy == 0 && !login_window,
            });
            return;
        } else if name == "NSWorkspaceDidTerminateApplicationNotification" {
            emit(Event::Terminated(pid));
        }
        emit(Event::ApplicationsChanged);
    }
}

extern "C" fn quit_requested(_: &Object, _: Sel, _: Id, _: Id) {
    eprintln!("tiny-switcher: macOS requested application shutdown");
    // Return the AppleEvent reply before Rust retires its workers and UI.
    STOP.store(true, Ordering::Relaxed);
}

pub struct WorkspaceObserver {
    object: Id,
    center: Id,
    event_manager: Id,
    application: Id,
}

impl WorkspaceObserver {
    pub fn new() -> Result<Self> {
        let app_class = class("NSApplication")?;
        unsafe {
            let app: Id = msg_send![app_class, sharedApplication];
            let _: BOOL = msg_send![app, setActivationPolicy: 1isize];
            let _: () = msg_send![app, finishLaunching];
            let mut declaration =
                ClassDecl::new("TinySwitcherWorkspaceObserver", class("NSObject")?)
                    .context("Cannot declare workspace observer")?;
            declaration.add_method(
                sel!(changed:),
                workspace_notification as extern "C" fn(&Object, Sel, Id),
            );
            declaration.add_method(
                sel!(quit:withReply:),
                quit_requested as extern "C" fn(&Object, Sel, Id, Id),
            );
            let observer_class = declaration.register();
            let object: Id = msg_send![observer_class, new];
            let workspace = workspace()?;
            let center: Id = msg_send![workspace, notificationCenter];
            for name in [
                "NSWorkspaceDidActivateApplicationNotification",
                "NSWorkspaceDidLaunchApplicationNotification",
                "NSWorkspaceDidTerminateApplicationNotification",
                "NSWorkspaceSessionDidResignActiveNotification",
                "NSWorkspaceSessionDidBecomeActiveNotification",
                "NSWorkspaceWillSleepNotification",
                "NSWorkspaceDidWakeNotification",
                "NSWorkspaceScreensDidSleepNotification",
                "NSWorkspaceScreensDidWakeNotification",
            ] {
                let name = CFString::new(name);
                let _: () = msg_send![center, addObserver: object selector: sel!(changed:) name: name.as_concrete_TypeRef() as Id object: ptr::null_mut::<Object>()];
            }
            let event_manager: Id =
                msg_send![class("NSAppleEventManager")?, sharedAppleEventManager];
            let _: () = msg_send![event_manager,
                setEventHandler: object
                andSelector: sel!(quit:withReply:)
                forEventClass: u32::from_be_bytes(*b"aevt")
                andEventID: u32::from_be_bytes(*b"quit")
            ];
            let observer = Self {
                object,
                center,
                event_manager,
                application: app,
            };
            // Initialize external AppleEvent delivery before starting the UI.
            observer.pump_events(Duration::ZERO)?;
            Ok(observer)
        }
    }

    pub fn pump_events(&self, timeout: Duration) -> Result<()> {
        objc::rc::autoreleasepool(|| {
            unsafe {
                let deadline: Id = msg_send![class("NSDate")?,
                    dateWithTimeIntervalSinceNow: timeout.as_secs_f64()
                ];
                let event: Id = msg_send![self.application,
                    nextEventMatchingMask: usize::MAX
                    untilDate: deadline
                    inMode: kCFRunLoopDefaultMode as Id
                    dequeue: YES
                ];
                if !event.is_null() {
                    let _: () = msg_send![self.application, sendEvent: event];
                }
            }
            Ok(())
        })
    }
}

impl Drop for WorkspaceObserver {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.event_manager,
                removeEventHandlerForEventClass: u32::from_be_bytes(*b"aevt")
                andEventID: u32::from_be_bytes(*b"quit")
            ];
            let _: () = msg_send![self.center, removeObserver: self.object];
            let _: () = msg_send![self.object, release];
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/src/observers.rs"]
mod tests;

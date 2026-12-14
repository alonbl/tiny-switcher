use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;
use std::time::Duration;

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

use super::{
    Element, Id, OwnedCf, ax_result, class, focused, focused_window_id, frontmost, string,
    workspace,
};
use crate::{Event, STOP, emit};

pub(super) struct Observer(pub(super) AXObserverRef);

impl Drop for Observer {
    fn drop(&mut self) {
        unsafe {
            CFRunLoopRemoveSource(
                CFRunLoopGetCurrent(),
                AXObserverGetRunLoopSource(self.0),
                kCFRunLoopCommonModes,
            );
            CFRelease(self.0.cast());
        }
    }
}

unsafe extern "C" fn ax_notification(
    _: AXObserverRef,
    element: AXUIElementRef,
    notification: CFStringRef,
    _: *mut c_void,
) {
    let mut pid = 0;
    if let Err(error) = ax_result(
        unsafe { AXUIElementGetPid(element, &mut pid) },
        "observer PID",
    ) {
        eprintln!("tiny-switcher: {error:#}");
        return;
    }
    let name = unsafe { CFString::wrap_under_get_rule(notification) }.to_string();
    if name == "AXFocusedWindowChanged" {
        match frontmost() {
            Ok(Some(front)) if front == pid => {
                let element = Element(OwnedCf(unsafe { CFRetain(element.cast()) }));
                emit(Event::Focus(
                    pid,
                    focused_window_id(pid, element.window_id()),
                ));
            }
            Ok(_) => {}
            Err(error) => eprintln!("tiny-switcher: {error:#}"),
        }
    }
    emit(Event::Refresh(pid));
}

fn report_focus(pid: i32, regular: bool) {
    let window_id = if unsafe { AXIsProcessTrusted() } {
        match focused(pid) {
            Ok(id) => id,
            Err(error) => {
                eprintln!("tiny-switcher: focused window for {pid}: {error:#}");
                None
            }
        }
    } else {
        None
    };
    emit(Event::Activated {
        pid,
        window_id,
        regular,
    });
}

pub(super) fn observer(pid: i32, app: &Element) -> Result<Observer> {
    let mut raw = ptr::null_mut();
    ax_result(
        unsafe { AXObserverCreate(pid, ax_notification, &mut raw) },
        "create AX observer",
    )?;
    ensure!(!raw.is_null(), "AXObserverCreate returned null");
    let observer = Observer(raw);
    for notification in [
        "AXFocusedWindowChanged",
        "AXMainWindowChanged",
        "AXWindowCreated",
    ] {
        let name = CFString::new(notification);
        if let Err(error) = ax_result(
            unsafe {
                AXObserverAddNotification(
                    raw,
                    app.raw(),
                    name.as_concrete_TypeRef(),
                    ptr::null_mut(),
                )
            },
            notification,
        ) {
            eprintln!("tiny-switcher: PID {pid} cannot subscribe: {error:#}");
        }
    }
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
            report_focus(pid, policy == 0 && !login_window);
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

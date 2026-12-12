use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use accessibility_sys::*;
use anyhow::{Context, Result, ensure};
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_foundation_sys::array::{
    CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFArrayRef,
};
use core_foundation_sys::base::{CFGetTypeID, CFRelease, CFRetain, CFTypeRef};
use core_foundation_sys::data::CFDataRef;
use core_foundation_sys::dictionary::{CFDictionaryGetTypeID, CFDictionaryGetValue};
use core_foundation_sys::runloop::*;
use core_foundation_sys::string::{CFStringGetTypeID, CFStringRef};
use core_foundation_sys::url::{CFURLGetString, CFURLGetTypeID};
use objc::declare::ClassDecl;
use objc::runtime::{BOOL, Class, Object, Sel, YES};
use objc::{msg_send, sel, sel_impl};

use crate::{Event, STOP, discovery, emit, model::WindowKey};

type Id = *mut Object;

#[repr(C)]
#[derive(Default)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    // Private AX -> WindowServer identity bridge; never substitute a pointer address.
    fn _AXUIElementGetWindow(element: AXUIElementRef, id: *mut u32) -> AXError;
    fn _AXUIElementCreateWithRemoteToken(token: CFDataRef) -> AXUIElementRef;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CFArrayRef;
    fn GetProcessForPID(pid: i32, psn: *mut ProcessSerialNumber) -> i32;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowLayer: CFStringRef;
}

struct OwnedCf(CFTypeRef);

impl Drop for OwnedCf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

pub struct Element(OwnedCf);

impl Element {
    fn remote(pid: i32, id: u64) -> Option<Self> {
        // Private AX remote-token layout for cross-Space lookup.
        let mut token = [0u8; 20];
        token[..4].copy_from_slice(&pid.to_le_bytes());
        token[8..12].copy_from_slice(&0x636f636fu32.to_le_bytes());
        token[12..].copy_from_slice(&id.to_le_bytes());
        let data = CFData::from_buffer(&token);
        let raw = unsafe { _AXUIElementCreateWithRemoteToken(data.as_concrete_TypeRef()) };
        (!raw.is_null()).then(|| Self(OwnedCf(raw.cast())))
    }

    fn application(pid: i32) -> Result<Self> {
        let raw = unsafe { AXUIElementCreateApplication(pid) };
        ensure!(!raw.is_null(), "Cannot create AX application for PID {pid}");
        let element = Self(OwnedCf(raw.cast()));
        ax_result(
            unsafe { AXUIElementSetMessagingTimeout(raw, 0.2) },
            "set AX timeout",
        )?;
        Ok(element)
    }

    fn is_live_window(&self) -> Result<bool> {
        let role = CFString::new("AXRole");
        let mut value = ptr::null();
        let status = unsafe {
            AXUIElementCopyAttributeValue(self.raw(), role.as_concrete_TypeRef(), &mut value)
        };
        if status == kAXErrorInvalidUIElement {
            return Ok(false);
        }
        ax_result(status, "check retained window liveness")?;
        ensure!(!value.is_null(), "AXRole returned null");
        let value = OwnedCf(value);
        ensure!(
            unsafe { CFGetTypeID(value.0) } == CFString::type_id(),
            "AXRole is not a string"
        );
        Ok(unsafe { CFString::wrap_under_get_rule(value.0.cast()) } == "AXWindow")
    }

    fn raw(&self) -> AXUIElementRef {
        self.0.0 as AXUIElementRef
    }

    fn attribute(&self, name: &str) -> Result<Option<OwnedCf>> {
        let key = CFString::new(name);
        let mut value = ptr::null();
        let status = unsafe {
            AXUIElementCopyAttributeValue(self.raw(), key.as_concrete_TypeRef(), &mut value)
        };
        if status == kAXErrorNoValue || status == kAXErrorAttributeUnsupported {
            return Ok(None);
        }
        ax_result(status, name)?;
        ensure!(!value.is_null(), "{name} returned null");
        Ok(Some(OwnedCf(value)))
    }

    fn text(&self, name: &str) -> Result<String> {
        let Some(value) = self.attribute(name)? else {
            return Ok(String::new());
        };
        ensure!(
            unsafe { CFGetTypeID(value.0) == CFStringGetTypeID() },
            "{name} is not a string"
        );
        Ok(unsafe { CFString::wrap_under_get_rule(value.0.cast()) }.to_string())
    }

    fn document_url(&self) -> Result<Option<String>> {
        find_page_url(self.clone(), |element, remaining| {
            if element.text("AXRole")? == "AXWebArea" {
                return Ok(PageNode::Page(element.url("AXURL")?));
            }
            let Some(array) = element.attribute("AXChildren")? else {
                return Ok(PageNode::Children(Vec::new()));
            };
            ensure!(
                unsafe { CFGetTypeID(array.0) == CFArrayGetTypeID() },
                "AXChildren is not an array"
            );
            let count = usize::try_from(unsafe { CFArrayGetCount(array.0.cast()) })?;
            ensure!(
                count <= remaining,
                "Safari page search exceeded its node limit"
            );
            let mut children = Vec::with_capacity(count);
            for i in 0..count {
                let raw = unsafe { CFArrayGetValueAtIndex(array.0.cast(), i as _) };
                ensure!(
                    !raw.is_null() && unsafe { CFGetTypeID(raw) == AXUIElementGetTypeID() },
                    "AXChildren contains a non-element"
                );
                children.push(Self(OwnedCf(unsafe { CFRetain(raw) })));
            }
            Ok(PageNode::Children(children))
        })
    }

    fn url(&self, name: &str) -> Result<Option<String>> {
        let Some(value) = self.attribute(name)? else {
            return Ok(None);
        };
        let kind = unsafe { CFGetTypeID(value.0) };
        let text = if kind == unsafe { CFStringGetTypeID() } {
            value.0.cast()
        } else if kind == unsafe { CFURLGetTypeID() } {
            unsafe { CFURLGetString(value.0.cast()) }
        } else {
            anyhow::bail!("{name} is neither a string nor a URL");
        };
        ensure!(!text.is_null(), "{name} returned an empty URL object");
        let url = unsafe { CFString::wrap_under_get_rule(text) }.to_string();
        Ok((!url.is_empty()).then_some(url))
    }

    fn flag(&self, name: &str) -> Result<bool> {
        Ok(self.optional_flag(name)?.unwrap_or(false))
    }

    fn optional_flag(&self, name: &str) -> Result<Option<bool>> {
        let Some(value) = self.attribute(name)? else {
            return Ok(None);
        };
        ensure!(
            unsafe { CFGetTypeID(value.0) } == CFBoolean::type_id(),
            "{name} is not a boolean"
        );
        Ok(Some(
            unsafe { CFBoolean::wrap_under_get_rule(value.0.cast()) }.into(),
        ))
    }

    fn window_id(&self) -> Result<u32> {
        let mut id = 0;
        ax_result(
            unsafe { _AXUIElementGetWindow(self.raw(), &mut id) },
            "resolve WindowServer ID",
        )?;
        ensure!(id != 0, "AX window has no WindowServer ID");
        Ok(id)
    }

    fn set_flag(&self, name: &str, value: bool) -> Result<()> {
        let key = CFString::new(name);
        let value = if value {
            CFBoolean::true_value()
        } else {
            CFBoolean::false_value()
        };
        ax_result(
            unsafe {
                AXUIElementSetAttributeValue(
                    self.raw(),
                    key.as_concrete_TypeRef(),
                    value.as_CFTypeRef(),
                )
            },
            name,
        )
    }
}

enum PageNode<T> {
    Page(Option<String>),
    Children(Vec<T>),
}

fn find_page_url<T>(
    root: T,
    mut inspect: impl FnMut(T, usize) -> Result<PageNode<T>>,
) -> Result<Option<String>> {
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut queue = VecDeque::from([(root, 0)]);
    let mut remaining = 127;
    let mut page = None;
    while let Some((element, depth)) = queue.pop_front() {
        ensure!(Instant::now() < deadline, "Safari page search timed out");
        match inspect(element, remaining)? {
            PageNode::Page(url) => {
                ensure!(page.is_none(), "Safari window exposes multiple page views");
                // Do not descend into page content or accidentally select an iframe's URL.
                page = Some(url);
            }
            PageNode::Children(children) => {
                ensure!(
                    children.is_empty() || depth < 8,
                    "Safari page search exceeded its depth limit"
                );
                ensure!(
                    children.len() <= remaining,
                    "Safari page search exceeded its node limit"
                );
                remaining -= children.len();
                queue.extend(children.into_iter().map(|child| (child, depth + 1)));
            }
        }
    }
    Ok(page.flatten())
}

impl Clone for Element {
    fn clone(&self) -> Self {
        Self(OwnedCf(unsafe { CFRetain(self.0.0) }))
    }
}

fn ax_result(status: AXError, operation: &str) -> Result<()> {
    ensure!(
        status == kAXErrorSuccess,
        "{operation}: Accessibility error {status}"
    );
    Ok(())
}

fn class(name: &str) -> Result<&'static Class> {
    Class::get(name).with_context(|| format!("AppKit class {name} is unavailable"))
}

fn workspace() -> Result<Id> {
    let class = class("NSWorkspace")?;
    let workspace: Id = unsafe { msg_send![class, sharedWorkspace] };
    ensure!(!workspace.is_null(), "NSWorkspace unavailable");
    Ok(workspace)
}

fn string(value: Id) -> String {
    if value.is_null() {
        return String::new();
    }
    unsafe { CFString::wrap_under_get_rule(value.cast()) }.to_string()
}

#[derive(Clone)]
pub struct AppInfo {
    pub pid: i32,
    pub name: String,
    pub hidden: bool,
    pub safari: bool,
}

pub fn apps() -> Result<Vec<AppInfo>> {
    let workspace = workspace()?;
    unsafe {
        let apps: Id = msg_send![workspace, runningApplications];
        ensure!(
            !apps.is_null(),
            "NSWorkspace returned no applications array"
        );
        let count: usize = msg_send![apps, count];
        let mut result = Vec::new();
        for i in 0..count {
            let app: Id = msg_send![apps, objectAtIndex: i];
            let policy: isize = msg_send![app, activationPolicy];
            if policy != 0 {
                continue;
            }
            let pid: i32 = msg_send![app, processIdentifier];
            let name: Id = msg_send![app, localizedName];
            let hidden: BOOL = msg_send![app, isHidden];
            let bundle_id: Id = msg_send![app, bundleIdentifier];
            let name = string(name);
            result.push(AppInfo {
                pid,
                name: if name.trim().is_empty() {
                    format!("Application {pid}")
                } else {
                    name
                },
                hidden: hidden == YES,
                safari: string(bundle_id) == "com.apple.Safari",
            });
        }
        Ok(result)
    }
}

pub fn frontmost() -> Result<Option<i32>> {
    let workspace = workspace()?;
    unsafe {
        let app: Id = msg_send![workspace, frontmostApplication];
        if app.is_null() {
            return Ok(None);
        }
        let pid: i32 = msg_send![app, processIdentifier];
        Ok(Some(pid))
    }
}

pub fn focused(pid: i32) -> Result<Option<u32>> {
    let app = Element::application(pid)?;
    let Some(value) = app.attribute("AXFocusedWindow")? else {
        return Ok(None);
    };
    ensure!(
        unsafe { CFGetTypeID(value.0) == AXUIElementGetTypeID() },
        "AXFocusedWindow has unexpected type"
    );
    Ok(focused_window_id(pid, Element(value).window_id()))
}

fn focused_window_id(pid: i32, identity: Result<u32>) -> Option<u32> {
    match identity {
        Ok(id) => Some(id),
        Err(error) => {
            // Finder can focus its desktop without a switchable WindowServer window.
            eprintln!(
                "tiny-switcher: focused element for PID {pid} has no resolved window ID: {error:#}"
            );
            None
        }
    }
}

#[derive(Clone)]
pub struct Window {
    pub key: WindowKey,
    pub title: String,
    pub minimized: bool,
    pub fullscreen: Option<bool>,
    pub document_url: Option<String>,
    document_retry_at: Option<Instant>,
    element: Element,
}

fn window(element: Element, info: &AppInfo) -> Result<Window> {
    let id = element.window_id()?;
    let title = element.text("AXTitle")?;
    let minimized = element.flag("AXMinimized")?;
    let mut window = Window {
        key: WindowKey { pid: info.pid, id },
        title: if title.trim().is_empty() {
            format!("{} - Untitled window ({id})", info.name)
        } else {
            title
        },
        minimized,
        fullscreen: None,
        document_url: None,
        document_retry_at: info.safari.then(Instant::now),
        element,
    };
    window.refresh_fullscreen();
    Ok(window)
}

fn windows(app: &Element, info: &AppInfo) -> Result<Vec<Window>> {
    let mut elements = Vec::new();
    if let Some(array) = app.attribute("AXWindows")? {
        ensure!(
            unsafe { CFGetTypeID(array.0) == CFArrayGetTypeID() },
            "AXWindows is not an array"
        );
        for i in 0..unsafe { CFArrayGetCount(array.0.cast()) } {
            let raw = unsafe { CFArrayGetValueAtIndex(array.0.cast(), i) };
            ensure!(
                !raw.is_null() && unsafe { CFGetTypeID(raw) == AXUIElementGetTypeID() },
                "AXWindows contains a non-element"
            );
            elements.push(Element(OwnedCf(unsafe { CFRetain(raw) })));
        }
    }
    // Some applications omit the focused full-screen window from AXWindows.
    for name in ["AXFocusedWindow", "AXMainWindow"] {
        if let Some(value) = app.attribute(name)? {
            ensure!(
                unsafe { CFGetTypeID(value.0) == AXUIElementGetTypeID() },
                "{name} is not an AX element"
            );
            elements.push(Element(value));
        }
    }
    let mut result: Vec<Window> = Vec::new();
    for element in elements {
        match window(element, info) {
            Ok(window) if !result.iter().any(|w| w.key == window.key) => result.push(window),
            Ok(_) => {}
            Err(error) => eprintln!("tiny-switcher: window in {}: {error:#}", info.name),
        }
    }
    Ok(result)
}

#[derive(Default)]
struct Inventory {
    live: HashSet<WindowKey>,
    candidates: HashMap<i32, HashSet<u32>>,
}

fn inventory() -> Result<Inventory> {
    let raw = unsafe { CGWindowListCopyWindowInfo(1 << 4, 0) }; // All, excluding desktop furniture.
    ensure!(!raw.is_null(), "WindowServer inventory is unavailable");
    let rows = OwnedCf(raw.cast());
    let number = |dict: CFTypeRef, key: CFStringRef| -> Result<i64> {
        let value = unsafe { CFDictionaryGetValue(dict.cast(), key.cast()) };
        ensure!(
            !value.is_null() && unsafe { CFGetTypeID(value) } == CFNumber::type_id(),
            "WindowServer inventory contains an invalid numeric field"
        );
        unsafe { CFNumber::wrap_under_get_rule(value.cast()) }
            .to_i64()
            .context("WindowServer numeric field is out of range")
    };
    let mut result = Inventory::default();
    for i in 0..unsafe { CFArrayGetCount(rows.0.cast()) } {
        let row = unsafe { CFArrayGetValueAtIndex(rows.0.cast(), i) };
        ensure!(
            !row.is_null() && unsafe { CFGetTypeID(row) } == unsafe { CFDictionaryGetTypeID() },
            "WindowServer inventory contains a non-dictionary"
        );
        let pid = i32::try_from(number(row, unsafe { kCGWindowOwnerPID })?)?;
        let id = u32::try_from(number(row, unsafe { kCGWindowNumber })?)?;
        result.live.insert(WindowKey { pid, id });
        if number(row, unsafe { kCGWindowLayer })? == 0 {
            result.candidates.entry(pid).or_default().insert(id);
        }
    }
    Ok(result)
}

pub fn scan_windows(
    pid: i32,
    requested: &HashSet<u32>,
    mut cursor: u64,
    budget: Duration,
) -> Result<(u64, Vec<discovery::RemoteWindow>)> {
    ensure!(
        pid != std::process::id() as i32,
        "Cannot scan own AppKit elements off-main"
    );
    let start = Instant::now();
    let mut found = Vec::new();
    let mut remaining = requested.clone();
    while start.elapsed() < budget && !remaining.is_empty() && !STOP.load(Ordering::Relaxed) {
        let id = cursor;
        cursor = cursor
            .checked_add(1)
            .context("AX element ID space exhausted")?;
        let Some(element) = Element::remote(pid, id) else {
            continue;
        };
        ax_result(
            unsafe { AXUIElementSetMessagingTimeout(element.raw(), 0.01) },
            "set discovery AX timeout",
        )?;
        let mut window_id = 0;
        let status = unsafe { _AXUIElementGetWindow(element.raw(), &mut window_id) };
        if status == kAXErrorInvalidUIElement || status == kAXErrorIllegalArgument {
            continue;
        }
        ax_result(status, "discover WindowServer ID")?;
        if !remaining.contains(&window_id) || element.text("AXRole")? != "AXWindow" {
            continue;
        }
        remaining.remove(&window_id);
        found.push(discovery::RemoteWindow {
            pid,
            id: window_id,
            element_id: id,
        });
    }
    Ok((cursor, found))
}

fn merge_windows(cached: &mut Vec<Window>, updates: Vec<Window>) {
    for mut update in updates {
        if let Some(existing) = cached.iter_mut().find(|window| window.key == update.key) {
            if update.document_retry_at.is_some() && update.title == existing.title {
                update.document_url.clone_from(&existing.document_url);
                if existing.document_retry_at.is_some() {
                    update.document_retry_at = existing.document_retry_at;
                }
            }
            *existing = update;
        } else {
            cached.push(update);
        }
    }
}

fn retain_live_windows(
    cached: &mut Vec<Window>,
    recovering: bool,
    mut check: impl FnMut(&mut Window) -> Result<bool>,
) -> Vec<WindowKey> {
    let mut closed = Vec::new();
    cached.retain_mut(|window| match check(window) {
        Ok(alive) => {
            if !alive {
                if recovering {
                    eprintln!(
                        "tiny-switcher: invalidated AX handle for {:?}; closure unconfirmed after workspace change",
                        window.key
                    );
                } else {
                    closed.push(window.key);
                }
            }
            alive
        }
        Err(error) => {
            eprintln!(
                "tiny-switcher: cannot confirm closure of {:?}: {error:#}",
                window.key
            );
            true
        }
    });
    closed
}

fn activate_window(key: WindowKey) -> Result<()> {
    type SetFrontWindow = unsafe extern "C" fn(*mut ProcessSerialNumber, u32, u32) -> i32;
    type PostEvent = unsafe extern "C" fn(*mut ProcessSerialNumber, *mut u8) -> i32;
    // AppKit loads SkyLight. Resolve these private entry points explicitly so an
    // unavailable API reports an error rather than reverting to app-only focus.
    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"_SLPSSetFrontProcessWithOptions".as_ptr(),
        )
    };
    ensure!(
        !symbol.is_null(),
        "macOS window-targeted activation is unavailable (_SLPSSetFrontProcessWithOptions)"
    );
    let set_front: SetFrontWindow = unsafe { std::mem::transmute(symbol) };
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"SLPSPostEventRecordTo".as_ptr()) };
    ensure!(
        !symbol.is_null(),
        "macOS key-window activation is unavailable (SLPSPostEventRecordTo)"
    );
    let post_event: PostEvent = unsafe { std::mem::transmute(symbol) };
    let mut psn = ProcessSerialNumber::default();
    let status = unsafe { GetProcessForPID(key.pid, &mut psn) };
    ensure!(
        status == 0,
        "Cannot resolve process {} for window activation: OSStatus {status}",
        key.pid
    );
    // A user-generated switch naming the window avoids activating an app's
    // previously active Space before raising the selected window.
    let status = unsafe { set_front(&mut psn, key.id, 0x200) };
    ensure!(
        status == 0,
        "Cannot activate PID {} window {}: WindowServer error {status}",
        key.pid,
        key.id
    );
    make_key_window(key, |record| unsafe {
        post_event(&mut psn, record.as_mut_ptr())
    })
}

fn make_key_window(key: WindowKey, mut post: impl FnMut(&mut [u8; 0x100]) -> i32) -> Result<()> {
    // Private CGSEventRecord: a 0xf8-byte record plus WindowServer read padding.
    // Both global and window-local coordinates stay outside window content.
    let mut record = [0u8; 0x100];
    record[0x04] = 0xf8;
    record[0x3a] = 0x10;
    record[0x3c..0x40].copy_from_slice(&key.id.to_ne_bytes());
    for offset in [0x10, 0x18, 0x20, 0x28] {
        record[offset..offset + 8].copy_from_slice(&300_000f64.to_ne_bytes());
    }
    record[0x08] = 1;
    let down = post(&mut record);
    // Always release the focus click, even if posting the down reported an error.
    record[0x08] = 2;
    let up = post(&mut record);
    ensure!(
        down == 0 && up == 0,
        "Cannot make PID {} window {} key: WindowServer event errors down={down}, up={up}",
        key.pid,
        key.id
    );
    Ok(())
}

pub fn reopen(pid: i32) -> Result<()> {
    let application_class = class("NSRunningApplication")?;
    let workspace = workspace()?;
    unsafe {
        let app: Id = msg_send![application_class, runningApplicationWithProcessIdentifier: pid];
        ensure!(!app.is_null(), "Application {pid} has exited");
        let url: Id = msg_send![app, bundleURL];
        ensure!(
            !url.is_null(),
            "Application {pid} has no bundle URL to reopen"
        );
        let configuration: Id = msg_send![class("NSWorkspaceOpenConfiguration")?, configuration];
        ensure!(
            !configuration.is_null(),
            "Cannot create application launch configuration"
        );
        let completion = block2::RcBlock::new(move |app: *mut c_void, error: *mut c_void| {
            let error = error.cast::<Object>();
            let error = if !error.is_null() {
                let description: Id = msg_send![error, localizedDescription];
                Some(format!(
                    "Cannot reopen application {pid}: {}",
                    string(description)
                ))
            } else if app.is_null() {
                Some(format!(
                    "Reopening application {pid} returned no application"
                ))
            } else {
                None
            };
            emit(Event::ReopenFinished(error));
        });
        // Use the application API, not a generic file/URL open of the app bundle.
        let _: () = msg_send![workspace,
            openApplicationAtURL: url
            configuration: configuration
            completionHandler: &*completion
        ];
    }
    Ok(())
}

pub fn quit(pid: i32) -> Result<()> {
    let application_class = class("NSRunningApplication")?;
    unsafe {
        let app: Id = msg_send![application_class, runningApplicationWithProcessIdentifier: pid];
        ensure!(!app.is_null(), "Application {pid} has exited");
        let accepted: BOOL = msg_send![app, terminate];
        ensure!(
            accepted == YES,
            "Application {pid} refused the quit request"
        );
    }
    Ok(())
}

impl Window {
    fn refresh_fullscreen(&mut self) {
        self.fullscreen = match self.element.optional_flag("AXFullScreen") {
            Ok(value) => value,
            Err(error) => {
                eprintln!(
                    "tiny-switcher: full-screen state for {:?}: {error:#}",
                    self.key
                );
                None
            }
        };
    }

    fn update_document(&mut self, result: Result<Option<String>>, now: Instant) {
        self.document_url = match result {
            Ok(url) => url,
            Err(error) => {
                eprintln!(
                    "tiny-switcher: Safari page metadata for {:?}: {error:#}",
                    self.key
                );
                None
            }
        };
        self.document_retry_at = self
            .document_url
            .is_none()
            .then_some(now + Duration::from_secs(2));
    }

    pub fn is_live(&self) -> Result<bool> {
        self.element.is_live_window()
    }

    pub fn close(&self) -> Result<()> {
        let button = self
            .element
            .attribute("AXCloseButton")?
            .context("This window does not expose a close button")?;
        ensure!(
            unsafe { CFGetTypeID(button.0) == AXUIElementGetTypeID() },
            "AXCloseButton is not an Accessibility element"
        );
        let button = Element(button);
        let action = CFString::new("AXPress");
        ax_result(
            unsafe { AXUIElementPerformAction(button.raw(), action.as_concrete_TypeRef()) },
            "close selected window",
        )
    }

    pub fn focus(&self) -> Result<()> {
        if self.element.flag("AXMinimized")? {
            #[cfg(debug_assertions)]
            eprintln!("tiny-switcher: restoring minimized window {:?}", self.key);
            self.element.set_flag("AXMinimized", false)?;
        }
        activate_window(self.key)?;
        let action = CFString::new("AXRaise");
        ax_result(
            unsafe { AXUIElementPerformAction(self.element.raw(), action.as_concrete_TypeRef()) },
            "raise selected window",
        )
    }
}

struct Observer(AXObserverRef);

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

fn observer(pid: i32, app: &Element) -> Result<Observer> {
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

pub struct TrackedApp {
    pub info: AppInfo,
    pub windows: Vec<Window>,
    app: Element,
    windows_readable: bool,
    _observer: Observer,
}

#[derive(Default)]
pub struct Tracker {
    pub apps: HashMap<i32, TrackedApp>,
    inventory: Inventory,
    recovering: bool,
    closed_windows: HashSet<WindowKey>,
}

impl Tracker {
    pub fn queue_safari_documents(&mut self, scope: Option<i32>) {
        let now = Instant::now();
        for app in self
            .apps
            .values_mut()
            .filter(|app| app.info.safari && scope.is_none_or(|pid| pid == app.info.pid))
        {
            for window in &mut app.windows {
                window.document_retry_at.get_or_insert(now);
            }
        }
    }

    pub fn retry_safari_document(&mut self, now: Instant, scope: Option<i32>) {
        retry_document(
            self.apps
                .values_mut()
                .filter(|app| app.info.safari && scope.is_none_or(|pid| pid == app.info.pid))
                .flat_map(|app| &mut app.windows),
            now,
            |window| window.element.document_url(),
        );
    }

    pub fn synchronize(&mut self) -> Result<Vec<i32>> {
        self.inventory = inventory()?;
        let infos = apps()?;
        let removed = self
            .apps
            .keys()
            .filter(|pid| !infos.iter().any(|a| a.pid == **pid))
            .copied()
            .collect::<Vec<_>>();
        for pid in &removed {
            self.apps.remove(pid);
        }
        for info in infos {
            if let Some(tracked) = self.apps.get_mut(&info.pid) {
                tracked.info = info;
                self.closed_windows.extend(retain_live_windows(
                    &mut tracked.windows,
                    self.recovering,
                    |window| {
                        if !window.element.is_live_window()? {
                            return Ok(false);
                        }
                        window.minimized = window.element.flag("AXMinimized")?;
                        window.refresh_fullscreen();
                        Ok(true)
                    },
                ));
            } else {
                let app = Element::application(info.pid)?;
                let observer = observer(info.pid, &app)?;
                let mut tracked = TrackedApp {
                    info,
                    windows: Vec::new(),
                    app,
                    windows_readable: false,
                    _observer: observer,
                };
                if let Err(error) = tracked.refresh() {
                    eprintln!("tiny-switcher: {}: {error:#}", tracked.info.name);
                }
                self.apps.insert(tracked.info.pid, tracked);
            }
        }
        self.closed_windows.retain(|key| {
            self.inventory.live.contains(key)
                && self
                    .apps
                    .get(&key.pid)
                    .is_some_and(|app| !app.windows.iter().any(|window| window.key == *key))
        });
        self.recovering = false;
        Ok(removed)
    }

    pub fn resume(&mut self) {
        self.closed_windows.clear();
        self.recovering = true;
    }

    pub fn app_windows_closed(&self, pid: i32) -> bool {
        self.apps.get(&pid).is_some_and(|app| {
            confirmed_windowless(
                &app.windows,
                app.windows_readable,
                pid,
                self.inventory.candidates.get(&pid),
                &self.closed_windows,
            )
        })
    }

    pub fn discovery_targets(&self) -> Vec<discovery::Target> {
        self.apps
            .values()
            .filter_map(|app| {
                let ids: HashSet<_> = self
                    .inventory
                    .candidates
                    .get(&app.info.pid)?
                    .iter()
                    .copied()
                    .filter(|id| {
                        !self.closed_windows.contains(&WindowKey {
                            pid: app.info.pid,
                            id: *id,
                        })
                    })
                    .filter(|id| !app.windows.iter().any(|window| window.key.id == *id))
                    .collect();
                (!ids.is_empty()).then_some(discovery::Target {
                    pid: app.info.pid,
                    ids,
                })
            })
            .collect()
    }

    pub fn live_window_ids(&self, pid: i32) -> Vec<u32> {
        let mut ids: HashSet<u32> = self
            .inventory
            .live
            .iter()
            .filter(|key| key.pid == pid)
            .map(|key| key.id)
            .collect();
        if let Some(app) = self.apps.get(&pid) {
            ids.extend(app.windows.iter().map(|window| window.key.id));
        }
        ids.into_iter().collect()
    }

    pub fn discovered(&mut self, remote: discovery::RemoteWindow) -> Result<()> {
        let key = WindowKey {
            pid: remote.pid,
            id: remote.id,
        };
        if !self.inventory.live.contains(&key) {
            return Ok(()); // A scan may finish after a surface was closed.
        }
        let Some(app) = self.apps.get_mut(&remote.pid) else {
            return Ok(());
        };
        let element = Element::remote(remote.pid, remote.element_id)
            .context("Discovered AX element disappeared")?;
        ensure!(
            element.window_id()? == remote.id,
            "Discovered AX identity changed"
        );
        ensure!(
            element.text("AXRole")? == "AXWindow",
            "Discovered element is not a window root"
        );
        ax_result(
            unsafe { AXUIElementSetMessagingTimeout(element.raw(), 0.2) },
            "set discovered-window AX timeout",
        )?;
        let window = window(element, &app.info)?;
        app.adopt(vec![window]);
        eprintln!(
            "tiny-switcher: {} now tracks {} windows across Spaces",
            app.info.name,
            app.windows.len()
        );
        Ok(())
    }

    pub fn refresh(&mut self, pid: i32) -> Result<()> {
        if let Some(app) = self.apps.get_mut(&pid) {
            app.refresh()?;
        }
        Ok(())
    }

    pub fn focus(&self, key: WindowKey) -> Result<()> {
        self.window(key)?.focus()
    }

    pub fn close(&self, key: WindowKey) -> Result<()> {
        self.window(key)?.close()
    }

    fn window(&self, key: WindowKey) -> Result<&Window> {
        self.apps
            .get(&key.pid)
            .and_then(|a| a.windows.iter().find(|w| w.key == key))
            .with_context(|| format!("Selected window {} has closed", key.id))
    }
}

fn retry_document<'a>(
    windows: impl Iterator<Item = &'a mut Window>,
    now: Instant,
    read: impl FnOnce(&Window) -> Result<Option<String>>,
) {
    let Some(window) = windows
        .filter(|window| window.document_retry_at.is_some_and(|due| due <= now))
        .min_by_key(|window| window.document_retry_at)
    else {
        return;
    };
    let result = read(window);
    window.update_document(result, now);
}

impl TrackedApp {
    fn refresh(&mut self) -> Result<()> {
        let result = windows(&self.app, &self.info);
        self.windows_readable = result.is_ok();
        let windows = result?;
        self.adopt(windows);
        Ok(())
    }

    fn adopt(&mut self, windows: Vec<Window>) {
        for window in &windows {
            if self.windows.iter().any(|w| w.key == window.key) {
                continue;
            }
            for name in [
                "AXUIElementDestroyed",
                "AXTitleChanged",
                "AXWindowMiniaturized",
                "AXWindowDeminiaturized",
            ] {
                let notification = CFString::new(name);
                let result = unsafe {
                    AXObserverAddNotification(
                        self._observer.0,
                        window.element.raw(),
                        notification.as_concrete_TypeRef(),
                        ptr::null_mut(),
                    )
                };
                if result != kAXErrorSuccess && result != kAXErrorNotificationAlreadyRegistered {
                    eprintln!(
                        "tiny-switcher: window {}: {name} subscription failed ({result})",
                        window.key.id
                    );
                }
            }
        }
        merge_windows(&mut self.windows, windows);
    }
}

fn confirmed_windowless(
    windows: &[Window],
    readable: bool,
    pid: i32,
    candidates: Option<&HashSet<u32>>,
    closed: &HashSet<WindowKey>,
) -> bool {
    readable
        && windows.is_empty()
        && candidates
            .into_iter()
            .flatten()
            .all(|id| closed.contains(&WindowKey { pid, id: *id }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Entry, History, Mode, Session};
    use anyhow::bail;

    #[test]
    fn key_window_events_are_paired_and_do_not_click_window_content() {
        let key = WindowKey { pid: 1, id: 456 };
        let mut records = Vec::new();
        make_key_window(key, |record| {
            records.push(*record);
            0
        })
        .unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!((records[0][0x08], records[1][0x08]), (1, 2));
        for record in &records {
            assert_eq!(
                u32::from_ne_bytes(record[0x3c..0x40].try_into().unwrap()),
                key.id,
            );
            for offset in [0x10, 0x18, 0x20, 0x28] {
                let coordinate = f64::from_ne_bytes(record[offset..offset + 8].try_into().unwrap());
                assert!(coordinate.is_finite() && coordinate > 100_000.0);
            }
            assert!(record[0xf8..].iter().all(|byte| *byte == 0));
        }
        records[0][0x08] = records[1][0x08];
        assert_eq!(records[0], records[1]);
    }

    #[test]
    fn key_window_post_errors_still_release_the_click_and_fail_explicitly() {
        for statuses in [[1, 0], [0, 1], [1, 2]] {
            let mut events = Vec::new();
            let result = make_key_window(WindowKey { pid: 1, id: 456 }, |record| {
                events.push(record[0x08]);
                statuses[events.len() - 1]
            });
            assert_eq!(events, [1, 2]);
            let error = result.unwrap_err().to_string();
            assert!(error.contains("PID 1 window 456"));
            assert!(error.contains(&format!("down={}, up={}", statuses[0], statuses[1])));
        }
    }

    #[test]
    fn accessibility_setup_precedes_optional_input_monitoring() {
        for (accessibility, listen_access, tap_unavailable, expected) in [
            (false, false, false, Some(Permission::Accessibility)),
            (false, true, false, Some(Permission::Accessibility)),
            (true, false, false, None),
            (true, true, false, None),
            (true, false, true, Some(Permission::InputMonitoring)),
            (true, true, true, None),
        ] {
            let permissions = Permissions {
                accessibility,
                listen_access,
            };
            assert_eq!(permissions.missing_permission(tap_unavailable), expected);
            assert_eq!(
                permissions.missing_message(tap_unavailable).is_some(),
                expected.is_some()
            );
        }
    }

    #[test]
    fn finder_desktop_without_a_window_id_still_switches_to_the_previous_app() {
        let mut history = History::default();
        history.observe(2, Some(20));
        history.observe(1, Some(10));
        let desktop = focused_window_id(
            1,
            Err(anyhow::anyhow!(
                "resolve WindowServer ID: Accessibility error {kAXErrorFailure}"
            )),
        );
        history.observe(1, desktop);
        assert_eq!(history.current_window(1), None);
        let mut entries = vec![
            Entry {
                pid: 1,
                window_id: None,
                title: "Finder".into(),
                app_name: "Finder".into(),
                minimized: false,
                closed: false,
                fullscreen: None,
            },
            Entry {
                pid: 2,
                window_id: Some(20),
                title: "Previous window".into(),
                app_name: "Other app".into(),
                minimized: false,
                closed: false,
                fullscreen: None,
            },
        ];
        history.order(&mut entries, Some((1, desktop)));
        let session = Session::new(Mode::AllWindows, entries, false, true).unwrap();
        assert_eq!(session.entries[session.selected].window_id, Some(20));

        let reopened = focused_window_id(1, Ok(11));
        history.observe(1, reopened);
        assert_eq!(history.current_window(1), Some(11));
    }

    fn cached_window(id: u32, title: &str) -> Window {
        let pid = std::process::id() as i32;
        Window {
            key: WindowKey { pid, id },
            title: title.into(),
            minimized: false,
            fullscreen: None,
            document_url: None,
            document_retry_at: None,
            // This test exercises cache reconciliation, not AX operations on the element.
            element: Element::application(pid).unwrap(),
        }
    }

    #[test]
    fn closed_marker_requires_confirmed_absence_not_discovery_or_access_failure() {
        let mut windows = vec![cached_window(10, "Closed")];
        let key = windows[0].key;
        let candidates = HashSet::from([10, 11]);
        let closed: HashSet<_> = retain_live_windows(&mut windows, false, |_| Ok(false))
            .into_iter()
            .collect();
        assert!(!confirmed_windowless(
            &windows,
            true,
            key.pid,
            Some(&candidates),
            &closed
        ));
        assert!(confirmed_windowless(
            &windows,
            true,
            key.pid,
            Some(&HashSet::from([10])),
            &closed
        ));
        assert!(!confirmed_windowless(
            &windows, false, key.pid, None, &closed
        ));
        assert!(confirmed_windowless(&windows, true, key.pid, None, &closed));

        let mut minimized = cached_window(12, "Minimized");
        minimized.minimized = true;
        let mut windows = vec![minimized];
        assert!(retain_live_windows(&mut windows, false, |_| Ok(true)).is_empty());
        assert!(!confirmed_windowless(
            &windows, true, key.pid, None, &closed
        ));
    }

    #[test]
    fn missing_safari_urls_retry_one_at_a_time_and_stop_after_recovery() {
        let now = Instant::now();
        let mut windows = [cached_window(10, "Loading"), cached_window(11, "Timed out")];
        windows[0].update_document(Ok(None), now);
        windows[1].update_document(Err(anyhow::anyhow!("Fixture AX timeout")), now);
        retry_document(windows.iter_mut(), now + Duration::from_secs(1), |_| {
            panic!("Retry ran before its deadline")
        });
        let due = now + Duration::from_secs(2);
        retry_document(windows.iter_mut(), due, |window| {
            assert_eq!(window.key.id, 10);
            Ok(None)
        });
        retry_document(windows.iter_mut(), due, |window| {
            assert_eq!(window.key.id, 11);
            Ok(Some("https://example.test/recovered".into()))
        });
        assert!(windows[0].document_url.is_none());
        assert_eq!(
            windows[1].document_url.as_deref(),
            Some("https://example.test/recovered")
        );
        assert!(windows[1].document_retry_at.is_none());
        retry_document(windows.iter_mut(), due, |_| {
            panic!("Successful or postponed reads must not retry immediately")
        });
        retry_document(windows.iter_mut(), due + Duration::from_secs(2), |window| {
            assert_eq!(window.key.id, 10);
            Ok(Some("https://example.test/loaded".into()))
        });
        assert!(
            windows
                .iter()
                .all(|window| window.document_retry_at.is_none())
        );
    }

    #[test]
    fn window_refresh_preserves_cached_urls_until_lazy_refresh_and_clears_changed_titles() {
        let now = Instant::now();
        let mut cached = vec![cached_window(10, "Same page")];
        cached[0].update_document(Ok(Some("https://example.test/old".into())), now);
        let mut update = cached_window(10, "Same page");
        update.document_retry_at = Some(now);
        merge_windows(&mut cached, vec![update]);
        assert_eq!(
            cached[0].document_url.as_deref(),
            Some("https://example.test/old")
        );
        assert_eq!(cached[0].document_retry_at, Some(now));

        retry_document(cached.iter_mut(), now, |_| {
            Err(anyhow::anyhow!("Fixture timeout"))
        });
        let deadline = cached[0].document_retry_at;
        let mut update = cached_window(10, "Same page");
        update.document_retry_at = Some(now + Duration::from_millis(100));
        merge_windows(&mut cached, vec![update]);
        assert_eq!(cached[0].document_retry_at, deadline);

        cached[0].update_document(Ok(Some("https://example.test/old".into())), now);
        let mut update = cached_window(10, "New page");
        update.document_retry_at = Some(now);
        merge_windows(&mut cached, vec![update]);
        assert!(cached[0].document_url.is_none());
        retry_document(cached.iter_mut(), now, |_| {
            Ok(Some("https://example.test/new".into()))
        });
        assert_eq!(
            cached[0].document_url.as_deref(),
            Some("https://example.test/new")
        );
    }

    #[test]
    fn safari_url_comes_from_the_page_view_not_the_window_or_page_contents() {
        let mut visited = Vec::new();
        let url = find_page_url(0, |node, _| {
            visited.push(node);
            Ok(match node {
                0 => PageNode::Children(vec![1, 2]),
                1 => PageNode::Children(Vec::new()),
                2 => PageNode::Children(vec![3]),
                3 => PageNode::Page(Some("https://example.test/active".into())),
                _ => panic!("Search entered page contents"),
            })
        })
        .unwrap();
        assert_eq!(url.as_deref(), Some("https://example.test/active"));
        assert_eq!(visited, [0, 1, 2, 3]);
        assert_eq!(
            find_page_url(0, |_, _| Ok(PageNode::<i32>::Page(None))).unwrap(),
            None
        );
    }

    #[test]
    fn safari_page_search_rejects_ambiguous_and_unbounded_trees() {
        assert!(
            find_page_url(0, |node, _| Ok(match node {
                0 => PageNode::Children(vec![1, 2]),
                _ => PageNode::Page(Some("https://example.test/".into())),
            }))
            .unwrap_err()
            .to_string()
            .contains("multiple page views")
        );
        assert!(
            find_page_url(0, |_, _| Ok(PageNode::Children(vec![0; 128])))
                .unwrap_err()
                .to_string()
                .contains("node limit")
        );
        assert!(
            find_page_url(0, |node, _| Ok(PageNode::Children(vec![node + 1])))
                .unwrap_err()
                .to_string()
                .contains("depth limit")
        );
    }

    #[test]
    fn partial_space_refresh_preserves_other_windows_and_updates_existing_ones() {
        let mut cached = vec![cached_window(10, "A"), cached_window(11, "B")];
        merge_windows(&mut cached, vec![cached_window(11, "Renamed")]);
        assert_eq!(cached.len(), 2);
        assert_eq!(cached[0].title, "A");
        assert_eq!(cached[1].title, "Renamed");
        merge_windows(&mut cached, Vec::new());
        assert!(retain_live_windows(&mut cached, false, |_| Ok(true)).is_empty());
        assert_eq!(cached.len(), 2);
        merge_windows(&mut cached, vec![cached_window(12, "C")]);
        assert!(retain_live_windows(&mut cached, false, |_| Ok(true)).is_empty());
        assert_eq!(
            cached
                .iter()
                .map(|window| window.key.id)
                .collect::<Vec<_>>(),
            [10, 11, 12]
        );
    }
    #[test]
    fn absent_surface_does_not_remove_a_live_minimized_window_or_its_metadata() {
        let mut cached = vec![
            cached_window(10, "A"),
            cached_window(11, "B"),
            cached_window(12, "C"),
        ];
        retain_live_windows(&mut cached, false, |window| {
            window.minimized = window.key.id == 11;
            Ok(window.key.id != 12)
        });
        assert_eq!(
            cached
                .iter()
                .map(|window| window.key.id)
                .collect::<Vec<_>>(),
            [10, 11]
        );
        assert!(cached[1].minimized);
        assert_eq!(cached[1].title, "B");
    }

    #[test]
    fn closed_ax_window_is_removed_even_when_windowserver_retains_its_surface() {
        let mut cached = vec![cached_window(10, "Closed"), cached_window(11, "Open")];
        retain_live_windows(&mut cached, false, |window| Ok(window.key.id != 10));
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].key.id, 11);
    }

    #[test]
    fn unresponsive_window_is_not_mistaken_for_a_closed_window() {
        let mut cached = vec![cached_window(10, "Busy")];
        retain_live_windows(&mut cached, false, |_| {
            bail!("Accessibility request timed out")
        });
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].key.id, 10);
    }

    #[test]
    fn workspace_recovery_retires_stale_handles_without_excluding_their_surfaces() {
        let mut tracker = Tracker::default();
        let mut cached = vec![
            cached_window(10, "Other Space"),
            cached_window(11, "Current"),
        ];
        let previous = cached[0].key;
        tracker.closed_windows.insert(previous);
        tracker.resume();
        tracker.closed_windows.extend(retain_live_windows(
            &mut cached,
            tracker.recovering,
            |window| Ok(window.key.id == 11),
        ));
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].key.id, 11);
        assert!(!tracker.closed_windows.contains(&previous));
        assert!(!confirmed_windowless(
            &[],
            true,
            previous.pid,
            Some(&HashSet::from([10])),
            &tracker.closed_windows
        ));
        assert!(confirmed_windowless(
            &[],
            true,
            previous.pid,
            None,
            &tracker.closed_windows
        ));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Permission {
    Accessibility,
    InputMonitoring,
}

impl Permission {
    pub fn request(self) {
        match self {
            Self::Accessibility => unsafe {
                let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
                let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
                AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
            },
            Self::InputMonitoring => unsafe {
                CGRequestListenEventAccess();
            },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    pub accessibility: bool,
    pub listen_access: bool,
}

impl Permissions {
    pub fn read() -> Self {
        Self {
            accessibility: unsafe { AXIsProcessTrusted() },
            listen_access: unsafe { CGPreflightListenEventAccess() },
        }
    }

    pub fn missing_permission(self, tap_unavailable: bool) -> Option<Permission> {
        if !self.accessibility {
            Some(Permission::Accessibility)
        } else if tap_unavailable && !self.listen_access {
            Some(Permission::InputMonitoring)
        } else {
            None
        }
    }

    pub fn missing_message(self, tap_unavailable: bool) -> Option<&'static str> {
        match self.missing_permission(tap_unavailable) {
            None => None,
            Some(Permission::Accessibility) => Some(
                "Accessibility is not granted to tiny-switcher. Use Accessibility settings in the menu bar.",
            ),
            Some(Permission::InputMonitoring) => Some(
                "Keyboard-event access is blocked for tiny-switcher. Use Input Monitoring settings in the menu bar.",
            ),
        }
    }
}

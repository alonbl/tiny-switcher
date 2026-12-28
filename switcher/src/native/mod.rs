mod accessibility;
mod observers;
mod permissions;

use accessibility::{Element, OwnedCf, ax_result};
#[cfg(test)]
use accessibility::{PageNode, find_page_url};
pub use observers::WorkspaceObserver;
use observers::{Observer, observer};
pub use permissions::{Permission, Permissions};

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use accessibility_sys::*;
use anyhow::{Context, Result, ensure};
use core_foundation::base::TCFType;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_foundation_sys::array::{
    CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex, CFArrayRef,
};
use core_foundation_sys::base::{CFEqual, CFGetTypeID, CFRetain, CFTypeRef};
use core_foundation_sys::data::CFDataRef;
use core_foundation_sys::dictionary::{CFDictionaryGetTypeID, CFDictionaryGetValue};
use core_foundation_sys::string::CFStringRef;
use objc::runtime::{BOOL, Class, Object, YES};
use objc::{msg_send, sel, sel_impl};

use crate::{Event, STOP, discovery, emit, favicons::Browser, model::WindowKey};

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
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CFArrayRef;
    fn GetProcessForPID(pid: i32, psn: *mut ProcessSerialNumber) -> i32;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowLayer: CFStringRef;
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
    pub browser: Option<Browser>,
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
                browser: Browser::from_bundle_id(&string(bundle_id)),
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
    Ok(focused_window_id(pid, Element::new(value)?.window_id()))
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
    pub page_id: Option<u64>,
    document_retry_at: Option<Instant>,
    element: Element,
    subscriptions: Option<observers::Subscriptions>,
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
        page_id: None,
        document_retry_at: info.browser.map(|_| Instant::now()),
        element,
        subscriptions: None,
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
            elements.push(Element::new(OwnedCf(unsafe { CFRetain(raw) }))?);
        }
    }
    // Some applications omit the focused full-screen window from AXWindows.
    for name in ["AXFocusedWindow", "AXMainWindow"] {
        if let Some(value) = app.attribute(name)? {
            ensure!(
                unsafe { CFGetTypeID(value.0) == AXUIElementGetTypeID() },
                "{name} is not an AX element"
            );
            elements.push(Element::new(value)?);
        }
    }
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for element in elements {
        match window(element, info) {
            Ok(window) if seen.insert(window.key) => result.push(window),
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
        let Some(element) = Element::remote(pid, id, 0.01)? else {
            continue;
        };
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

#[derive(Default)]
pub struct WindowCache {
    items: Vec<Window>,
    positions: HashMap<WindowKey, usize>,
}

impl std::ops::Deref for WindowCache {
    type Target = [Window];

    fn deref(&self) -> &[Window] {
        &self.items
    }
}

impl<'a> IntoIterator for &'a WindowCache {
    type Item = &'a Window;
    type IntoIter = std::slice::Iter<'a, Window>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl WindowCache {
    pub fn by_key(&self, key: WindowKey) -> Option<&Window> {
        self.items.get(*self.positions.get(&key)?)
    }

    fn by_key_mut(&mut self, key: WindowKey) -> Option<&mut Window> {
        self.items.get_mut(*self.positions.get(&key)?)
    }

    fn remove(&mut self, key: WindowKey) {
        if let Some(index) = self.positions.remove(&key) {
            self.items.swap_remove(index);
            if let Some(moved) = self.items.get(index) {
                self.positions.insert(moved.key, index);
            }
        }
    }
}

fn replace_window(existing: &mut Window, mut update: Window) {
    if unsafe { CFEqual(existing.element.raw().cast(), update.element.raw().cast()) } != 0 {
        update.subscriptions = existing.subscriptions.take();
    }
    if update.document_retry_at.is_some() && update.title == existing.title {
        update.document_url.clone_from(&existing.document_url);
        update.page_id = existing.page_id;
        if existing.document_retry_at.is_some() {
            update.document_retry_at = existing.document_retry_at;
        }
    }
    *existing = update;
}

fn merge_windows(cached: &mut WindowCache, updates: Vec<Window>) {
    for update in updates {
        if let Some(existing) = cached.by_key_mut(update.key) {
            replace_window(existing, update);
        } else {
            cached.positions.insert(update.key, cached.items.len());
            cached.items.push(update);
        }
    }
}

fn retain_live_window(
    cached: &mut WindowCache,
    key: WindowKey,
    recovering: bool,
    check: impl FnOnce(&mut Window) -> Result<bool>,
) -> Option<WindowKey> {
    match check(cached.by_key_mut(key)?) {
        Ok(true) => None,
        Ok(false) => {
            cached.remove(key);
            if recovering {
                eprintln!(
                    "tiny-switcher: invalidated AX handle for {key:?}; closure unconfirmed after workspace change"
                );
            }
            (!recovering).then_some(key)
        }
        Err(error) => {
            eprintln!("tiny-switcher: cannot confirm closure of {key:?}: {error:#}");
            None
        }
    }
}

fn reconcile_batch(
    pending: &mut VecDeque<WindowKey>,
    budget: Duration,
    mut check: impl FnMut(WindowKey),
) {
    let started = Instant::now();
    while started.elapsed() < budget {
        let Some(key) = pending.pop_front() else {
            break;
        };
        check(key);
    }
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

pub fn reopen(pid: i32, generation: u64) -> Result<()> {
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
            emit(Event::ReopenFinished(generation, error));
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
        self.document_retry_at = Some(now + Duration::from_secs(2));
        match result {
            Ok(Some(url)) => {
                if self.document_url.as_ref() != Some(&url) {
                    static NEXT_PAGE: AtomicU64 = AtomicU64::new(1);
                    self.page_id = Some(
                        NEXT_PAGE
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                                id.checked_add(1)
                            })
                            .expect("Favicon page identity exhausted"),
                    );
                }
                self.document_url = Some(url);
                self.document_retry_at = None;
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!(
                    "tiny-switcher: browser page metadata for {:?}: {error:#}",
                    self.key
                );
            }
        }
    }

    pub fn document_url_pending(&self) -> bool {
        self.document_retry_at.is_some()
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
        let button = Element::new(button)?;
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

pub struct TrackedApp {
    pub info: AppInfo,
    pub windows: WindowCache,
    app: Option<Element>,
    windows_readable: bool,
    observer: Option<Observer>,
    retry_at: Option<Instant>,
}

#[derive(Default)]
pub struct Tracker {
    pub apps: HashMap<i32, TrackedApp>,
    inventory: Inventory,
    recovering: bool,
    closed_windows: HashSet<WindowKey>,
    reconciliation: VecDeque<WindowKey>,
}

impl Tracker {
    pub fn queue_browser_documents(&mut self, scope: Option<i32>) {
        let now = Instant::now();
        for app in self
            .apps
            .values_mut()
            .filter(|app| app.info.browser.is_some() && scope.is_none_or(|pid| pid == app.info.pid))
        {
            for window in &mut app.windows.items {
                window.document_retry_at.get_or_insert(now);
            }
        }
    }

    pub fn retry_browser_document(&mut self, now: Instant, scope: Option<i32>) -> Option<Instant> {
        let firefox_apps: HashMap<_, _> = self
            .apps
            .values()
            .filter(|app| {
                app.info.browser == Some(Browser::Firefox)
                    && scope.is_none_or(|pid| pid == app.info.pid)
            })
            .filter_map(|app| app.app.clone().map(|element| (app.info.pid, element)))
            .collect();
        retry_document(
            self.apps
                .values_mut()
                .filter(|app| {
                    app.info.browser.is_some() && scope.is_none_or(|pid| pid == app.info.pid)
                })
                .flat_map(|app| &mut app.windows.items),
            now,
            |window| {
                if let Some(app) = firefox_apps.get(&window.key.pid) {
                    // Firefox enables its lazy tree when the application's role is queried.
                    ensure!(
                        app.text("AXRole")? == "AXApplication",
                        "Firefox did not expose its application Accessibility role"
                    );
                }
                window.element.document_url()
            },
        )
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
            let tracked = self
                .apps
                .entry(info.pid)
                .or_insert_with(|| TrackedApp::new(info.clone()));
            tracked.info = info;
            if let Err(error) =
                tracked.initialize(Instant::now(), Element::application, observer, windows)
            {
                eprintln!(
                    "tiny-switcher: {}: {error:#}; will retry",
                    tracked.info.name
                );
            }
        }
        self.closed_windows.retain(|key| {
            self.inventory.live.contains(key)
                && self
                    .apps
                    .get(&key.pid)
                    .is_some_and(|app| app.windows.by_key(*key).is_none())
        });
        if self.reconciliation.is_empty() {
            self.reconciliation = self
                .apps
                .values()
                .flat_map(|app| app.windows.iter().map(|window| window.key))
                .collect();
        }
        Ok(removed)
    }

    pub fn reconcile(&mut self) {
        reconcile_batch(&mut self.reconciliation, Duration::from_millis(10), |key| {
            if let Some(app) = self.apps.get_mut(&key.pid) {
                self.closed_windows.extend(retain_live_window(
                    &mut app.windows,
                    key,
                    self.recovering,
                    |window| {
                        if !window.element.is_live_window()? {
                            return Ok(false);
                        }
                        if let Some(observer) = &app.observer {
                            observer.retry_window(window);
                        }
                        window.minimized = window.element.flag("AXMinimized")?;
                        window.refresh_fullscreen();
                        Ok(true)
                    },
                ));
            }
        });
        self.refresh_changed_windows();
        if self.reconciliation.is_empty() {
            self.recovering = false;
        }
    }

    fn refresh_changed_windows(&mut self) {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(10) {
            let Some(key) = observers::next_changed() else {
                break;
            };
            let Some(app) = self.apps.get_mut(&key.pid) else {
                continue;
            };
            self.closed_windows.extend(retain_live_window(
                &mut app.windows,
                key,
                self.recovering,
                |cached| {
                    if !cached.is_live()? {
                        return Ok(false);
                    }
                    let update = window(cached.element.clone(), &app.info)?;
                    ensure!(update.key == key, "Changed AX window identity");
                    replace_window(cached, update);
                    Ok(true)
                },
            ));
        }
    }

    pub fn is_reconciling(&self) -> bool {
        !self.reconciliation.is_empty()
    }

    pub fn resume(&mut self) {
        observers::reset_changes();
        for app in self.apps.values_mut() {
            if app.retry_at.is_some() {
                app.retry_at = Some(Instant::now());
            }
            for window in &mut app.windows.items {
                window.subscriptions = None;
            }
        }
        self.closed_windows.clear();
        self.reconciliation.clear();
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
                    .filter(|id| {
                        app.windows
                            .by_key(WindowKey {
                                pid: app.info.pid,
                                id: *id,
                            })
                            .is_none()
                    })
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
        let element = Element::remote(remote.pid, remote.element_id, 0.2)?
            .context("Discovered AX element disappeared")?;
        ensure!(
            element.window_id()? == remote.id,
            "Discovered AX identity changed"
        );
        ensure!(
            element.text("AXRole")? == "AXWindow",
            "Discovered element is not a window root"
        );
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
            .and_then(|a| a.windows.by_key(key))
            .with_context(|| format!("Selected window {} has closed", key.id))
    }
}

fn retry_document<'a>(
    windows: impl Iterator<Item = &'a mut Window>,
    now: Instant,
    read: impl FnOnce(&Window) -> Result<Option<String>>,
) -> Option<Instant> {
    let mut earliest = None;
    let window = windows
        .filter(|window| {
            let Some(due) = window.document_retry_at else {
                return false;
            };
            earliest = Some(earliest.map_or(due, |at: Instant| at.min(due)));
            due <= now
        })
        .min_by_key(|window| (window.document_url.is_some(), window.document_retry_at));
    if let Some(window) = window {
        let result = read(window);
        window.update_document(result, now);
        Some(Instant::now() + Duration::from_millis(50))
    } else {
        earliest
    }
}

impl TrackedApp {
    fn new(info: AppInfo) -> Self {
        Self {
            info,
            windows: WindowCache::default(),
            app: None,
            windows_readable: false,
            observer: None,
            retry_at: None,
        }
    }

    fn initialize(
        &mut self,
        now: Instant,
        application: impl FnOnce(i32) -> Result<Element>,
        observe: impl FnOnce(i32, &Element, bool) -> Result<Observer>,
        enumerate: impl FnOnce(&Element, &AppInfo) -> Result<Vec<Window>>,
    ) -> Result<()> {
        let pid = self.info.pid;
        if let (Some(observer), Some(app)) = (&mut self.observer, &self.app) {
            observer.retry(pid, app);
            if self.windows_readable {
                return Ok(());
            }
        }
        if self.retry_at.is_some_and(|due| now < due) {
            return Ok(());
        }
        let retrying = self.retry_at.is_some();
        self.retry_at = Some(now + Duration::from_secs(2));
        if self.app.is_none() {
            self.app = Some(application(pid)?);
        }
        let app = self.app.as_ref().context("Missing AX application")?;
        if self.observer.is_none() {
            match observe(pid, app, retrying) {
                Ok(observer) => self.observer = Some(observer),
                Err(error) => {
                    eprintln!("tiny-switcher: PID {pid}: {error:#}; will retry");
                    if self.windows_readable {
                        return Ok(());
                    }
                }
            }
        }
        let result = enumerate(app, &self.info);
        self.windows_readable = result.is_ok();
        self.adopt(result?);
        if self.observer.is_some() {
            self.retry_at = None;
        }
        Ok(())
    }

    fn refresh(&mut self) -> Result<()> {
        let app = self.app.as_ref().context("AX application unavailable")?;
        let result = windows(app, &self.info);
        self.windows_readable = result.is_ok();
        let windows = result?;
        self.adopt(windows);
        Ok(())
    }

    fn adopt(&mut self, windows: Vec<Window>) {
        let first_new = self.windows.len();
        merge_windows(&mut self.windows, windows);
        if let Some(observer) = &self.observer {
            for window in &mut self.windows.items[first_new..] {
                observer.retry_window(window);
            }
        }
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
#[path = "../../../tests/src/native.rs"]
mod tests;

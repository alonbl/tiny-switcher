mod accessibility;
mod activation;
mod applications;
mod observers;
mod permissions;

use accessibility::{Element, OwnedCf, ax_result};
#[cfg(test)]
use accessibility::{PageNode, find_page_url};
use activation::activate_window;
#[cfg(test)]
use activation::make_key_window;
use applications::{AppInfo, Id, apps, class, string, workspace};
pub use applications::{frontmost, quit, reopen};
pub use observers::WorkspaceObserver;
use observers::{Observer, observer};
pub use permissions::{Permission, Permissions};

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{STOP, discovery, favicons::Browser, model::WindowKey};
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

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    // Private AX -> WindowServer identity bridge; never substitute a pointer address.
    fn _AXUIElementGetWindow(element: AXUIElementRef, id: *mut u32) -> AXError;
    fn _AXUIElementCreateWithRemoteToken(token: CFDataRef) -> AXUIElementRef;
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CFArrayRef;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowLayer: CFStringRef;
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
    document_revision: u64,
    remote_id: Option<u64>,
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
        document_revision: next_revision(),
        remote_id: None,
        document_retry_at: info.browser.map(|_| Instant::now()),
        element,
        subscriptions: None,
    };
    window.refresh_fullscreen();
    Ok(window)
}

fn window_elements(app: &Element, check: impl Fn() -> Result<()>) -> Result<Vec<Element>> {
    let mut elements = Vec::new();
    if let Some(array) = app.attribute("AXWindows")? {
        ensure!(
            unsafe { CFGetTypeID(array.0) == CFArrayGetTypeID() },
            "AXWindows is not an array"
        );
        for i in 0..unsafe { CFArrayGetCount(array.0.cast()) } {
            check()?;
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
        check()?;
        if let Some(value) = app.attribute(name)? {
            ensure!(
                unsafe { CFGetTypeID(value.0) == AXUIElementGetTypeID() },
                "{name} is not an AX element"
            );
            elements.push(Element::new(value)?);
        }
    }
    Ok(elements)
}

fn windows(app: &Element, info: &AppInfo) -> Result<Vec<Window>> {
    let elements = window_elements(app, || Ok(()))?;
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
    update.remote_id = update.remote_id.or(existing.remote_id);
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

fn next_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("Browser metadata identity exhausted")
}

#[derive(Clone, Copy)]
pub struct DocumentTarget {
    pub key: WindowKey,
    pub browser: Browser,
    pub revision: u64,
    pub remote_id: Option<u64>,
}

impl DocumentTarget {
    pub fn read(self, cancelled: &AtomicBool) -> Result<Option<String>> {
        ensure!(
            self.key.pid != std::process::id() as i32,
            "Cannot query own AppKit elements off-main"
        );
        let deadline = Instant::now() + Duration::from_millis(250);
        let check = || {
            ensure!(
                !cancelled.load(Ordering::Relaxed) && !STOP.load(Ordering::Relaxed),
                "Browser URL read cancelled"
            );
            ensure!(Instant::now() < deadline, "Browser window lookup timed out");
            Ok(())
        };
        check()?;
        let app = Element::application(self.key.pid)?;
        if self.browser == Browser::Firefox {
            // Firefox enables its lazy tree when the application's role is queried.
            ensure!(
                app.text("AXRole")? == "AXApplication",
                "Firefox did not expose its application Accessibility role"
            );
        }
        check()?;
        if let Some(id) = self.remote_id
            && let Some(element) = Element::remote(self.key.pid, id, 0.2)?
            && element.window_id().ok() == Some(self.key.id)
            && element.text("AXRole")? == "AXWindow"
        {
            return element.document_url(check);
        }
        check()?;
        for element in window_elements(&app, check)? {
            check()?;
            if element.window_id().ok() == Some(self.key.id) {
                return element.document_url(check);
            }
        }
        anyhow::bail!("Browser window not available through Accessibility")
    }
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

    fn finish_document(
        &mut self,
        target: DocumentTarget,
        result: Result<Option<String>>,
        now: Instant,
    ) -> bool {
        if self.key != target.key || self.document_revision != target.revision {
            return false;
        }
        self.update_document(result, now);
        true
    }

    fn update_document(&mut self, result: Result<Option<String>>, now: Instant) {
        self.document_retry_at = Some(now + Duration::from_secs(2));
        match result {
            Ok(Some(url)) => {
                if self.document_url.as_ref() != Some(&url) {
                    self.page_id = Some(next_revision());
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

    pub fn next_browser_document(
        &mut self,
        now: Instant,
        scope: Option<i32>,
    ) -> (Option<DocumentTarget>, Option<Instant>) {
        let (window, due) = next_document(
            self.apps
                .values_mut()
                .filter(|app| {
                    app.info.browser.is_some() && scope.is_none_or(|pid| pid == app.info.pid)
                })
                .flat_map(|app| &mut app.windows.items),
            now,
        );
        let target = window.map(|window| (window.key, window.document_revision, window.remote_id));
        (
            target.and_then(|(key, revision, remote_id)| {
                Some(DocumentTarget {
                    key,
                    revision,
                    remote_id,
                    browser: self.apps.get(&key.pid)?.info.browser?,
                })
            }),
            due,
        )
    }

    pub fn finish_browser_document(
        &mut self,
        target: DocumentTarget,
        result: Result<Option<String>>,
        now: Instant,
    ) -> bool {
        if let Some(app) = self.apps.get_mut(&target.key.pid)
            && app.info.browser == Some(target.browser)
            && let Some(window) = app.windows.by_key_mut(target.key)
        {
            return window.finish_document(target, result, now);
        }
        false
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

    pub fn reconcile(&mut self) -> bool {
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
        let changed = self.refresh_changed_windows();
        if self.reconciliation.is_empty() {
            self.recovering = false;
        }
        changed
    }

    fn refresh_changed_windows(&mut self) -> bool {
        let mut changed = false;
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(10) {
            let Some(key) = observers::next_changed() else {
                break;
            };
            let Some(app) = self.apps.get_mut(&key.pid) else {
                continue;
            };
            changed |= app.info.browser.is_some();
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
        changed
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
        let mut window = window(element, &app.info)?;
        window.remote_id = Some(remote.element_id);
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

fn next_document<'a>(
    windows: impl Iterator<Item = &'a mut Window>,
    now: Instant,
) -> (Option<&'a mut Window>, Option<Instant>) {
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
    (window, earliest)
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

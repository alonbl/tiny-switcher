use crate::model::{DocumentRevision, PageId};
mod accessibility;
mod activation;
mod applications;
mod inventory;
mod observers;
mod permissions;
mod tracker;
pub use tracker::Tracker;

use accessibility::{Element, OwnedCf, ax_result};
#[cfg(test)]
use accessibility::{PageNode, find_page_url};
use activation::activate_window;
#[cfg(test)]
use activation::make_key_window;
use applications::{AppInfo, Id, class, string, workspace};
pub use applications::{frontmost, quit, reopen};

pub use observers::WorkspaceObserver;

pub use permissions::{Permission, Permissions};

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{STOP, discovery, favicons::Browser, model::WindowKey};
use accessibility_sys::*;
use anyhow::{Context, Result, ensure};
use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex};
use core_foundation_sys::base::{CFGetTypeID, CFRetain};
use core_foundation_sys::data::CFDataRef;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    // Private AX -> WindowServer identity bridge; never substitute a pointer address.
    fn _AXUIElementGetWindow(element: AXUIElementRef, id: *mut u32) -> AXError;
    fn _AXUIElementCreateWithRemoteToken(token: CFDataRef) -> AXUIElementRef;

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
    title_available: bool,
    pub minimized: bool,
    pub fullscreen: Option<bool>,
    pub document_url: Option<String>,
    pub page_id: Option<PageId>,
    document_revision: DocumentRevision,
    remote_id: Option<u64>,
    document_retry_at: Option<Instant>,
    element: Element,
    subscriptions: Option<observers::Subscriptions>,
}

enum WindowRead {
    Role(Element),
    Identity(Element),
    Title(Element, u32),
    Minimized(Element, u32, Option<String>),
    Fullscreen(Window),
}

impl WindowRead {
    // One potentially blocking AX operation per step. Only publish complete reads.
    fn step(self, info: &AppInfo) -> Result<std::ops::ControlFlow<Window, Self>> {
        use std::ops::ControlFlow::{Break, Continue};
        Ok(Continue(match self {
            Self::Role(element) => {
                ensure!(
                    element.is_live_window()?,
                    "Discovered element is not a window root"
                );
                Self::Identity(element)
            }
            Self::Identity(element) => {
                let id = element.window_id()?;
                Self::Title(element, id)
            }
            Self::Title(element, id) => {
                let title = element.optional_text("AXTitle")?;
                Self::Minimized(element, id, title)
            }
            Self::Minimized(element, id, title) => {
                let minimized = element.flag("AXMinimized")?;
                Self::Fullscreen(Window {
                    key: WindowKey { pid: info.pid, id },
                    title_available: title.is_some(),
                    title: match title {
                        None => format!("{} - Title unavailable ({id})", info.name),
                        Some(text) if text.trim().is_empty() => {
                            format!("{} - Untitled window ({id})", info.name)
                        }
                        Some(text) => text,
                    },
                    minimized,
                    fullscreen: None,
                    document_url: None,
                    page_id: None,
                    document_revision: DocumentRevision(next_revision()),
                    remote_id: None,
                    document_retry_at: info.browser.map(|_| Instant::now()),
                    element,
                    subscriptions: None,
                })
            }
            Self::Fullscreen(mut window) => {
                window.refresh_fullscreen();
                return Ok(Break(window));
            }
        }))
    }
}

fn window(element: Element, info: &AppInfo) -> Result<Window> {
    let mut read = WindowRead::Identity(element);
    loop {
        match read.step(info)? {
            std::ops::ControlFlow::Break(window) => return Ok(window),
            std::ops::ControlFlow::Continue(next) => read = next,
        }
    }
}

#[derive(Default)]
enum WindowElements {
    #[default]
    List,
    Array(OwnedCf, core_foundation_sys::base::CFIndex),
    Focused(bool),
    Main(bool),
    Done(bool),
}

impl WindowElements {
    fn step(&mut self, app: &Element) -> Result<Option<Element>> {
        match self {
            Self::List => {
                if let Some(array) = app.attribute("AXWindows")? {
                    ensure!(
                        unsafe { CFGetTypeID(array.0) == CFArrayGetTypeID() },
                        "AXWindows is not an array"
                    );
                    *self = Self::Array(array, 0);
                } else {
                    *self = Self::Focused(false);
                }
                Ok(None)
            }
            Self::Array(array, index) => {
                if *index == unsafe { CFArrayGetCount(array.0.cast()) } {
                    *self = Self::Focused(true);
                    return Ok(None);
                }
                let raw = unsafe { CFArrayGetValueAtIndex(array.0.cast(), *index) };
                *index += 1;
                ensure!(
                    !raw.is_null() && unsafe { CFGetTypeID(raw) == AXUIElementGetTypeID() },
                    "AXWindows contains a non-element"
                );
                Element::new(OwnedCf(unsafe { CFRetain(raw) })).map(Some)
            }
            // Some applications omit the focused full-screen window from AXWindows.
            Self::Focused(complete) => {
                *self = Self::Main(*complete);
                app.attribute("AXFocusedWindow")?
                    .map(Element::new)
                    .transpose()
            }
            Self::Main(complete) => {
                *self = Self::Done(*complete);
                app.attribute("AXMainWindow")?.map(Element::new).transpose()
            }
            Self::Done(_) => Ok(None),
        }
    }
}

fn window_elements(app: &Element, check: impl Fn() -> Result<()>) -> Result<(Vec<Element>, bool)> {
    let mut elements = Vec::new();
    let mut cursor = WindowElements::default();
    loop {
        check()?;
        if let WindowElements::Done(complete) = cursor {
            return Ok((elements, complete));
        }
        if let Some(value) = cursor.step(app)? {
            elements.push(value);
        }
    }
}

struct Enumeration {
    items: Vec<Window>,
    complete: bool,
}

fn windows(app: &Element, info: &AppInfo) -> Result<Enumeration> {
    let (elements, complete) = window_elements(app, || Ok(()))?;
    Ok(collect_windows(
        elements.into_iter().map(|element| window(element, info)),
        complete,
        &info.name,
    ))
}

fn collect_windows(
    reads: impl Iterator<Item = Result<Window>>,
    complete: bool,
    name: &str,
) -> Enumeration {
    let mut result = Enumeration {
        items: Vec::new(),
        complete,
    };
    let mut seen = HashSet::new();
    for read in reads {
        match read {
            Ok(window) if seen.insert(window.key) => result.items.push(window),
            Ok(_) => {}
            Err(error) => {
                result.complete = false;
                eprintln!("tiny-switcher: window in {name}: {error:#}");
            }
        }
    }
    result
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

fn next_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("Browser metadata identity exhausted")
}

#[derive(Clone, Copy)]
pub struct DocumentTarget {
    pub key: WindowKey,
    pub browser: Browser,
    pub revision: DocumentRevision,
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
        for element in window_elements(&app, check)?.0 {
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
                    self.page_id = Some(PageId::new(next_revision()).expect("Zero page revision"));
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

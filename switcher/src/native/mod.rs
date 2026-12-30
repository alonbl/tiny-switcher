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
pub use activation::foreground_pid_at_press;
pub(crate) use activation::left_button_down;
use applications::{AppInfo, Id, class, string, workspace};
pub use applications::{frontmost, quit, reopen};

pub use observers::WorkspaceObserver;

pub use permissions::{Permission, Permissions};

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{STOP, favicons::Browser, model::WindowKey};
use accessibility_sys::*;
use anyhow::{Context, Result, ensure};
use core_foundation::base::TCFType;
use core_foundation::string::CFString;
use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex};
use core_foundation_sys::base::{CFEqual, CFGetTypeID, CFRetain};
use core_foundation_sys::data::CFDataRef;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    // Private AX -> WindowServer identity bridge; never substitute a pointer address.
    fn _AXUIElementGetWindow(element: AXUIElementRef, id: *mut u32) -> AXError;
    fn _AXUIElementCreateWithRemoteToken(token: CFDataRef) -> AXUIElementRef;

}

fn focused_element(pid: i32) -> Result<Option<Element>> {
    Element::application(pid)?.focused_window()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Focus {
    Window(std::num::NonZeroU32),
    Windowless,
}

impl Focus {
    pub fn window_id(self) -> Option<u32> {
        match self {
            Self::Window(id) => Some(id.get()),
            Self::Windowless => None,
        }
    }
}

pub fn focused(pid: i32) -> Result<Focus> {
    match focused_element(pid)? {
        Some(window) => focused_window_id(pid, window.window_number()),
        None => Ok(Focus::Windowless),
    }
}

pub struct ActivationRead {
    pub pid: i32,
    window: Option<Element>,
}

impl ActivationRead {
    pub fn new(pid: i32) -> Self {
        Self { pid, window: None }
    }

    pub fn step(mut self) -> Result<std::ops::ControlFlow<Focus, Self>> {
        use std::ops::ControlFlow::{Break, Continue};
        if let Some(window) = self.window {
            return Ok(Break(focused_window_id(self.pid, window.window_number())?));
        }
        self.window = focused_element(self.pid)?;
        Ok(if self.window.is_some() {
            Continue(self)
        } else {
            Break(Focus::Windowless)
        })
    }
}

fn focused_window_id(pid: i32, identity: Result<u32>) -> Result<Focus> {
    classify_focus(identity, || applications::is_finder(pid))
}

fn classify_focus(
    identity: Result<u32>,
    is_finder: impl FnOnce() -> Result<bool>,
) -> Result<Focus> {
    match identity {
        Ok(id) => Ok(std::num::NonZeroU32::new(id).map_or(Focus::Windowless, Focus::Window)),
        Err(error) => {
            if !error
                .downcast_ref::<accessibility::AxFailure>()
                .is_some_and(|failure| failure.status == kAXErrorFailure)
                || !is_finder()?
            {
                return Err(error);
            }
            // Finder can focus its desktop without a switchable WindowServer window.
            eprintln!("tiny-switcher: Finder focus has no resolved window ID: {error:#}");
            Ok(Focus::Windowless)
        }
    }
}

#[derive(Clone)]
pub struct Window {
    pub key: WindowKey,
    pub title: String,
    title_available: bool,
    title_failed: bool,
    standard: bool,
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
    Minimized(Element, u32, Result<Option<String>>),
    Subrole(Window),
    Fullscreen(Window),
}

pub(crate) fn blank_label(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || c == '\u{200b}')
}

impl WindowRead {
    fn is_reading(&self, other: &Element) -> bool {
        let element = match self {
            Self::Role(element)
            | Self::Identity(element)
            | Self::Title(element, _)
            | Self::Minimized(element, ..) => element,
            Self::Subrole(window) | Self::Fullscreen(window) => &window.element,
        };
        unsafe { CFEqual(element.raw().cast(), other.raw().cast()) != 0 }
    }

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
                let title = element.optional_text("AXTitle");
                Self::Minimized(element, id, title)
            }
            Self::Minimized(element, id, title) => {
                let minimized = element.flag("AXMinimized")?;
                Self::Subrole(Window::from_read(info, element, id, title, minimized))
            }
            Self::Subrole(mut window) => {
                match window.element.optional_text("AXSubrole") {
                    Ok(role) => window.standard = role.as_deref() == Some("AXStandardWindow"),
                    Err(error) => {
                        eprintln!("tiny-switcher: subrole for {:?}: {error:#}", window.key)
                    }
                }
                Self::Fullscreen(window)
            }
            Self::Fullscreen(mut window) => {
                window.refresh_fullscreen();
                return Ok(Break(window));
            }
        }))
    }
}

impl Window {
    fn from_read(
        info: &AppInfo,
        element: Element,
        id: u32,
        title: Result<Option<String>>,
        minimized: bool,
    ) -> Self {
        let title_failed = title.is_err();
        let title = title.unwrap_or_else(|error| {
            eprintln!(
                "tiny-switcher: title for PID {} window {id}: {error:#}; will retry",
                info.pid
            );
            None
        });
        Self {
            key: WindowKey { pid: info.pid, id },
            title_failed,
            standard: false,
            title_available: title.is_some(),
            title: match title {
                None => format!("{} - Title unavailable ({id})", info.name),
                Some(text) if blank_label(&text) => {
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

pub(crate) fn probe_window(pid: i32, requested: &HashSet<u32>, id: u64) -> Result<Option<u32>> {
    let Some(element) = Element::remote(pid, id, 0.01)? else {
        return Ok(None);
    };
    let mut window_id = 0;
    let status = unsafe { _AXUIElementGetWindow(element.raw(), &mut window_id) };
    if status == kAXErrorInvalidUIElement || status == kAXErrorIllegalArgument {
        return Ok(None);
    }
    ax_result(status, "discover WindowServer ID")?;
    Ok(
        (requested.contains(&window_id) && element.text("AXRole")? == "AXWindow")
            .then_some(window_id),
    )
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
        let mut cursor = WindowElements::default();
        while !matches!(cursor, WindowElements::Done(_)) {
            check()?;
            let Some(element) = cursor.step(&app)? else {
                continue;
            };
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

    fn focus(&self, request_key: bool, mut allowed: impl FnMut() -> Result<bool>) -> Result<bool> {
        if self.element.flag("AXMinimized")? {
            if !allowed()? {
                return Ok(false);
            }
            #[cfg(debug_assertions)]
            eprintln!("tiny-switcher: restoring minimized window {:?}", self.key);
            self.element.set_flag("AXMinimized", false)?;
        }
        if !activate_window(self.key, request_key, allowed)? {
            return Ok(false);
        }
        self.element.raise()?;
        Ok(true)
    }
}

impl Element {
    fn raise(&self) -> Result<()> {
        let action = CFString::new("AXRaise");
        ax_result(
            unsafe { AXUIElementPerformAction(self.raw(), action.as_concrete_TypeRef()) },
            "raise selected window",
        )
    }
}

pub fn raise_if_covered(target: WindowKey, allowed: impl FnOnce() -> bool) -> Result<()> {
    if frontmost()? != Some(target.pid) || !inventory::covered(target)? {
        return Ok(());
    }
    let Some(window) = focused_element(target.pid)? else {
        return Ok(());
    };
    if window.window_number()? == target.id
        && frontmost()? == Some(target.pid)
        && !activation::left_button_down()
        && allowed()
    {
        window.raise()?;
        #[cfg(debug_assertions)]
        eprintln!("tiny-switcher: repeated AXRaise for covered {target:?}");
    }
    Ok(())
}

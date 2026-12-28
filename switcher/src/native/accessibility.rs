use std::collections::VecDeque;
use std::ptr;
use std::time::{Duration, Instant};

use accessibility_sys::*;
use anyhow::{Result, ensure};
use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::data::CFData;
use core_foundation::string::CFString;
use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetTypeID, CFArrayGetValueAtIndex};
use core_foundation_sys::base::{CFGetTypeID, CFRelease, CFRetain, CFTypeRef};
use core_foundation_sys::string::CFStringGetTypeID;
use core_foundation_sys::url::{CFURLGetString, CFURLGetTypeID};

use super::{_AXUIElementCreateWithRemoteToken, _AXUIElementGetWindow};

pub(super) struct OwnedCf(pub(super) CFTypeRef);

impl Drop for OwnedCf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

pub(super) struct Element(OwnedCf);

impl Element {
    pub(super) fn new(value: OwnedCf) -> Result<Self> {
        Self::with_timeout(value, 0.2)
    }

    pub(super) fn with_timeout(value: OwnedCf, seconds: f32) -> Result<Self> {
        ensure!(
            !value.0.is_null() && unsafe { CFGetTypeID(value.0) == AXUIElementGetTypeID() },
            "Expected an Accessibility element"
        );
        ax_result(
            unsafe { AXUIElementSetMessagingTimeout(value.0.cast_mut().cast(), seconds) },
            "set AX timeout",
        )?;
        Ok(Self(value))
    }

    pub(super) fn remote(pid: i32, id: u64, timeout: f32) -> Result<Option<Self>> {
        // Private AX remote-token layout for cross-Space lookup.
        let mut token = [0u8; 20];
        token[..4].copy_from_slice(&pid.to_le_bytes());
        token[8..12].copy_from_slice(&0x636f636fu32.to_le_bytes());
        token[12..].copy_from_slice(&id.to_le_bytes());
        let data = CFData::from_buffer(&token);
        let raw = unsafe { _AXUIElementCreateWithRemoteToken(data.as_concrete_TypeRef()) };
        (!raw.is_null())
            .then(|| Self::with_timeout(OwnedCf(raw.cast()), timeout))
            .transpose()
    }

    pub(super) fn application(pid: i32) -> Result<Self> {
        let raw = unsafe { AXUIElementCreateApplication(pid) };
        ensure!(!raw.is_null(), "Cannot create AX application for PID {pid}");
        Self::new(OwnedCf(raw.cast()))
    }

    pub(super) fn is_live_window(&self) -> Result<bool> {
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

    pub(super) fn raw(&self) -> AXUIElementRef {
        self.0.0 as AXUIElementRef
    }

    pub(super) fn attribute(&self, name: &str) -> Result<Option<OwnedCf>> {
        match self.read_attribute(name) {
            Err(error)
                if error
                    .downcast_ref::<AxFailure>()
                    .is_some_and(|e| e.status == kAXErrorAttributeUnsupported) =>
            {
                Ok(None)
            }
            result => result,
        }
    }

    pub(super) fn focused_window(&self) -> Result<Option<Self>> {
        self.read_attribute("AXFocusedWindow")?
            .map(Self::new)
            .transpose()
    }

    fn read_attribute(&self, name: &str) -> Result<Option<OwnedCf>> {
        let key = CFString::new(name);
        let mut value = ptr::null();
        let status = unsafe {
            AXUIElementCopyAttributeValue(self.raw(), key.as_concrete_TypeRef(), &mut value)
        };
        if !Self::attribute_present(name, status)? {
            return Ok(None);
        }
        ensure!(!value.is_null(), "{name} returned null");
        Ok(Some(OwnedCf(value)))
    }

    pub(super) fn attribute_present(name: &str, status: AXError) -> Result<bool> {
        if status == kAXErrorNoValue {
            return Ok(false);
        }
        ax_result(status, name)?;
        Ok(true)
    }

    pub(super) fn text(&self, name: &str) -> Result<String> {
        Ok(self.optional_text(name)?.unwrap_or_default())
    }

    pub(super) fn optional_text(&self, name: &str) -> Result<Option<String>> {
        let Some(value) = self.attribute(name)? else {
            return Ok(None);
        };
        ensure!(
            unsafe { CFGetTypeID(value.0) == CFStringGetTypeID() },
            "{name} is not a string"
        );
        Ok(Some(
            unsafe { CFString::wrap_under_get_rule(value.0.cast()) }.to_string(),
        ))
    }

    pub(super) fn document_url(&self, check: impl Fn() -> Result<()>) -> Result<Option<String>> {
        find_page_url(self.clone(), |element, remaining| {
            check()?;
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
                "Browser page search exceeded its node limit"
            );
            let mut children = Vec::with_capacity(count);
            for i in 0..count {
                let raw = unsafe { CFArrayGetValueAtIndex(array.0.cast(), i as _) };
                ensure!(
                    !raw.is_null() && unsafe { CFGetTypeID(raw) == AXUIElementGetTypeID() },
                    "AXChildren contains a non-element"
                );
                children.push(Self::new(OwnedCf(unsafe { CFRetain(raw) }))?);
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

    pub(super) fn flag(&self, name: &str) -> Result<bool> {
        Ok(self.optional_flag(name)?.unwrap_or(false))
    }

    pub(super) fn optional_flag(&self, name: &str) -> Result<Option<bool>> {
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

    pub(super) fn window_id(&self) -> Result<u32> {
        let id = self.window_number()?;
        ensure!(id != 0, "AX window has no WindowServer ID");
        Ok(id)
    }

    pub(super) fn window_number(&self) -> Result<u32> {
        let mut id = 0;
        ax_result(
            unsafe { _AXUIElementGetWindow(self.raw(), &mut id) },
            "resolve WindowServer ID",
        )?;
        Ok(id)
    }

    pub(super) fn set_flag(&self, name: &str, value: bool) -> Result<()> {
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

pub(super) enum PageNode<T> {
    Page(Option<String>),
    Children(Vec<T>),
}

pub(super) fn find_page_url<T>(
    root: T,
    mut inspect: impl FnMut(T, usize) -> Result<PageNode<T>>,
) -> Result<Option<String>> {
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut queue = VecDeque::from([(root, 0)]);
    let mut remaining = 127;
    let mut page = None;
    while let Some((element, depth)) = queue.pop_front() {
        ensure!(Instant::now() < deadline, "Browser page search timed out");
        match inspect(element, remaining)? {
            PageNode::Page(url) => {
                ensure!(page.is_none(), "Browser window exposes multiple page views");
                // Do not descend into page content or accidentally select an iframe's URL.
                page = Some(url);
            }
            PageNode::Children(children) => {
                ensure!(
                    children.is_empty() || depth < 8,
                    "Browser page search exceeded its depth limit"
                );
                ensure!(
                    children.len() <= remaining,
                    "Browser page search exceeded its node limit"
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

#[derive(Debug)]
pub(super) struct AxFailure {
    pub(super) status: AXError,
    operation: String,
}

impl std::fmt::Display for AxFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: Accessibility error {}", self.operation, self.status)
    }
}

impl std::error::Error for AxFailure {}

pub(super) fn ax_result(status: AXError, operation: &str) -> Result<()> {
    if status != kAXErrorSuccess {
        return Err(AxFailure {
            status,
            operation: operation.into(),
        }
        .into());
    }
    Ok(())
}

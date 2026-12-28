use core_foundation::number::CFNumber;
use core_foundation_sys::dictionary::{CFDictionaryGetTypeID, CFDictionaryGetValue};
use core_foundation_sys::string::CFStringRef;

use super::{OwnedCf, WindowKey};
use anyhow::{Context, Result, ensure};
use core_foundation::base::TCFType;
use core_foundation_sys::array::{CFArrayGetCount, CFArrayGetValueAtIndex, CFArrayRef};
use core_foundation_sys::base::{CFGetTypeID, CFTypeRef};
use std::collections::{HashMap, HashSet};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> CFArrayRef;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowLayer: CFStringRef;
}

#[derive(Default)]
pub(super) struct Inventory {
    pub(super) live: HashSet<WindowKey>,
    pub(super) candidates: HashMap<i32, HashSet<u32>>,
}

pub(super) fn inventory() -> Result<Inventory> {
    window_inventory(0)
}

pub(super) fn onscreen_inventory() -> Result<Inventory> {
    window_inventory(1) // kCGWindowListOptionOnScreenOnly
}

fn window_inventory(options: u32) -> Result<Inventory> {
    let raw = unsafe { CGWindowListCopyWindowInfo(options | (1 << 4), 0) }; // Exclude desktop furniture.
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

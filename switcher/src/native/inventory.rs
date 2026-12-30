use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation_sys::dictionary::{CFDictionaryGetTypeID, CFDictionaryGetValue};
use core_foundation_sys::string::CFStringRef;
use core_graphics::geometry::CGRect;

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
    static kCGWindowAlpha: CFStringRef;
    static kCGWindowBounds: CFStringRef;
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
    let mut result = Inventory::default();
    visit_windows(options, |key, normal, _| {
        result.live.insert(key);
        if normal {
            result.candidates.entry(key.pid).or_default().insert(key.id);
        }
        Ok(())
    })?;
    Ok(result)
}

pub(super) fn covered(target: WindowKey) -> Result<bool> {
    Ok(covered_in_order(target, &visible_surfaces()?))
}

pub(super) fn visible_surfaces() -> Result<Vec<(WindowKey, CGRect)>> {
    let mut surfaces = Vec::new();
    visit_windows(1, |key, normal, row| {
        if normal
            && unsafe { number(row, kCGWindowAlpha) }?
                .to_f64()
                .context("Invalid window alpha")?
                > 0.0
        {
            let bounds = unsafe { CFDictionaryGetValue(row.cast(), kCGWindowBounds.cast()) };
            ensure!(
                !bounds.is_null() && unsafe { CFGetTypeID(bounds) == CFDictionaryGetTypeID() },
                "Invalid WindowServer bounds"
            );
            let dict = unsafe { CFDictionary::wrap_under_get_rule(bounds.cast()) };
            let rect =
                CGRect::from_dict_representation(&dict).context("Invalid window rectangle")?;
            if !rect.is_empty() {
                surfaces.push((key, rect));
            }
        }
        Ok(())
    })?;
    Ok(surfaces)
}

pub(super) fn covered_in_order(target: WindowKey, surfaces: &[(WindowKey, CGRect)]) -> bool {
    let Some(index) = surfaces.iter().position(|(key, _)| *key == target) else {
        return false;
    };
    surfaces[..index]
        .iter()
        .any(|(key, rect)| key.pid != target.pid && rect.is_intersects(&surfaces[index].1))
}

unsafe fn number(dict: CFTypeRef, key: CFStringRef) -> Result<CFNumber> {
    let value = unsafe { CFDictionaryGetValue(dict.cast(), key.cast()) };
    ensure!(
        !value.is_null() && unsafe { CFGetTypeID(value) } == CFNumber::type_id(),
        "WindowServer inventory contains an invalid numeric field"
    );
    Ok(unsafe { CFNumber::wrap_under_get_rule(value.cast()) })
}

fn visit_windows(
    options: u32,
    mut visit: impl FnMut(WindowKey, bool, CFTypeRef) -> Result<()>,
) -> Result<()> {
    let raw = unsafe { CGWindowListCopyWindowInfo(options | (1 << 4), 0) }; // Exclude desktop furniture.
    ensure!(!raw.is_null(), "WindowServer inventory is unavailable");
    let rows = OwnedCf(raw.cast());
    let integer = |dict: CFTypeRef, key: CFStringRef| -> Result<i64> {
        unsafe { number(dict, key) }?
            .to_i64()
            .context("WindowServer numeric field is out of range")
    };
    for i in 0..unsafe { CFArrayGetCount(rows.0.cast()) } {
        let row = unsafe { CFArrayGetValueAtIndex(rows.0.cast(), i) };
        ensure!(
            !row.is_null() && unsafe { CFGetTypeID(row) } == unsafe { CFDictionaryGetTypeID() },
            "WindowServer inventory contains a non-dictionary"
        );
        let pid = i32::try_from(integer(row, unsafe { kCGWindowOwnerPID })?)?;
        let id = u32::try_from(integer(row, unsafe { kCGWindowNumber })?)?;
        visit(
            WindowKey { pid, id },
            integer(row, unsafe { kCGWindowLayer })? == 0,
            row,
        )?;
    }
    Ok(())
}

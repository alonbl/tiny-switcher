use anyhow::{Result, ensure};

use crate::model::WindowKey;

const USER_GENERATED: u32 = 0x200;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn GetFrontProcess(psn: *mut ProcessSerialNumber) -> i16;
    fn GetProcessPID(psn: *const ProcessSerialNumber, pid: *mut i32) -> i32;
    fn GetProcessForPID(pid: i32, psn: *mut ProcessSerialNumber) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

pub fn foreground_pid_at_press() -> Result<i32> {
    let mut psn = ProcessSerialNumber::default();
    let status = unsafe { GetFrontProcess(&mut psn) };
    ensure!(status == 0, "GetFrontProcess failed: {status}");
    let mut pid = 0;
    let status = unsafe { GetProcessPID(&psn, &mut pid) };
    ensure!(status == 0 && pid > 0, "GetProcessPID: {status}, PID {pid}");
    Ok(pid)
}

pub(super) fn activate_window(
    key: WindowKey,
    allowed: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    type SetFrontWindow = unsafe extern "C" fn(*mut ProcessSerialNumber, u32, u32) -> i32;
    // AppKit loads SkyLight. Resolve this private entry point explicitly so an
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
    let mut psn = ProcessSerialNumber::default();
    let status = unsafe { GetProcessForPID(key.pid, &mut psn) };
    ensure!(
        status == 0,
        "Cannot resolve process {} for window activation: OSStatus {status}",
        key.pid
    );
    activate_if_allowed(key, allowed, || unsafe {
        set_front(&mut psn, key.id, USER_GENERATED)
    })
}

pub(super) fn activate_if_allowed(
    key: WindowKey,
    allowed: impl FnOnce() -> Result<bool>,
    set_front: impl FnOnce() -> i32,
) -> Result<bool> {
    if !allowed()? {
        return Ok(false);
    }
    // A user-generated switch naming the window avoids activating an app's
    // previously active Space before raising the selected window.
    let status = set_front();
    ensure!(
        status == 0,
        "Cannot activate PID {} window {}: WindowServer error {status}",
        key.pid,
        key.id
    );
    Ok(true)
}

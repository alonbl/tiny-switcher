use anyhow::{Result, ensure};

use crate::model::WindowKey;

const USER_GENERATED: u32 = 0x200;
const RECORD_BYTES: usize = 0x100;
const LENGTH: usize = 0x04;
const EVENT_KIND: usize = 0x08;
const COORDINATES: [usize; 4] = [0x10, 0x18, 0x20, 0x28];
const WINDOW_FLAGS: usize = 0x3a;
const WINDOW_ID: std::ops::Range<usize> = 0x3c..0x40;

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
    let psn = &mut psn as *mut ProcessSerialNumber;
    activate_if_allowed(
        key,
        allowed,
        || unsafe { set_front(psn, key.id, USER_GENERATED) },
        |record| unsafe { post_event(psn, record.as_mut_ptr()) },
    )
}

pub(super) fn activate_if_allowed(
    key: WindowKey,
    allowed: impl FnOnce() -> Result<bool>,
    set_front: impl FnOnce() -> i32,
    post: impl FnMut(&mut [u8; RECORD_BYTES]) -> i32,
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
    make_key_window(key, post)?;
    Ok(true)
}

pub(super) fn make_key_window(
    key: WindowKey,
    mut post: impl FnMut(&mut [u8; RECORD_BYTES]) -> i32,
) -> Result<()> {
    // Private CGSEventRecord: a 0xf8-byte record plus WindowServer read padding.
    // Both global and window-local coordinates stay outside window content.
    let mut record = [0u8; RECORD_BYTES];
    record[LENGTH] = 0xf8;
    record[WINDOW_FLAGS] = 0x10;
    record[WINDOW_ID].copy_from_slice(&key.id.to_ne_bytes());
    for offset in COORDINATES {
        record[offset..offset + 8].copy_from_slice(&300_000f64.to_ne_bytes());
    }
    record[EVENT_KIND] = 1;
    let down = post(&mut record);
    // Always release the focus click, even if posting the down reported an error.
    record[EVENT_KIND] = 2;
    let up = post(&mut record);
    ensure!(
        down == 0 && up == 0,
        "Cannot make PID {} window {} key: WindowServer event errors down={down}, up={up}",
        key.pid,
        key.id
    );
    Ok(())
}

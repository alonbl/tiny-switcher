use anyhow::{Result, ensure};

use crate::model::WindowKey;

const USER_GENERATED: u32 = 0x200;
const RECORD_BYTES: usize = 0x100;
const EVENT_KIND: usize = 0x08;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn GetFrontProcess(psn: *mut ProcessSerialNumber) -> i16;
    fn GetProcessPID(psn: *const ProcessSerialNumber, pid: *mut i32) -> i32;
    fn GetProcessForPID(pid: i32, psn: *mut ProcessSerialNumber) -> i32;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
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

pub(crate) fn left_button_down() -> bool {
    // Combined session state, left button.
    unsafe { CGEventSourceButtonState(0, 0) }
}

pub(super) fn activate_window(
    key: WindowKey,
    request_key: bool,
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
    let activated = activate_if_allowed(key, allowed, || unsafe {
        set_front(&mut psn, key.id, USER_GENERATED)
    })?;
    if activated && request_key && !left_button_down() {
        let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"SLPSPostEventRecordTo".as_ptr()) };
        if symbol.is_null() {
            eprintln!("tiny-switcher: cannot make {key:?} key: SLPSPostEventRecordTo unavailable");
        } else {
            type PostEvent = unsafe extern "C" fn(*mut ProcessSerialNumber, *mut u8) -> i32;
            let post: PostEvent = unsafe { std::mem::transmute(symbol) };
            // Still issue AXRaise and verify the observed focus if posting failed.
            if let Err(error) =
                make_key_window(key, |record| unsafe { post(&mut psn, record.as_mut_ptr()) })
            {
                eprintln!("tiny-switcher: {error:#}");
            } else {
                #[cfg(debug_assertions)]
                eprintln!("tiny-switcher: posted key-window request for {key:?}");
            }
        }
    } else if activated {
        #[cfg(debug_assertions)]
        eprintln!(
            "tiny-switcher: key request skipped for {key:?}: {}",
            if request_key {
                "left button held"
            } else {
                "unresolved inventory or dialog"
            }
        );
    }
    Ok(activated)
}

pub(super) fn make_key_window(
    key: WindowKey,
    mut post: impl FnMut(&mut [u8; RECORD_BYTES]) -> i32,
) -> Result<()> {
    // Private CGSEventRecord: retain read padding after the declared 0xf8 bytes.
    let mut record = [0u8; RECORD_BYTES];
    record[0x04] = 0xf8;
    record[0x3a] = 0x10;
    record[0x3c..0x40].copy_from_slice(&key.id.to_ne_bytes());
    // Keep global and window-local coordinates outside the window's content.
    for offset in [0x10, 0x18, 0x20, 0x28] {
        record[offset..offset + 8].copy_from_slice(&300_000f64.to_ne_bytes());
    }
    record[EVENT_KIND] = 1;
    let down = post(&mut record);
    record[EVENT_KIND] = 2;
    let up = post(&mut record);
    ensure!(
        down == 0 && up == 0,
        "Cannot make {key:?} key: WindowServer event errors down={down}, up={up}"
    );
    Ok(())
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

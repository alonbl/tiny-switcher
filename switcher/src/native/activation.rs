use anyhow::{Result, ensure};

use crate::model::WindowKey;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn GetProcessForPID(pid: i32, psn: *mut ProcessSerialNumber) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}

pub(super) fn activate_window(key: WindowKey) -> Result<()> {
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

pub(super) fn make_key_window(
    key: WindowKey,
    mut post: impl FnMut(&mut [u8; 0x100]) -> i32,
) -> Result<()> {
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

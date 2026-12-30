use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};

pub static STOP: AtomicBool = AtomicBool::new(false);

pub fn nonblocking(pipe: &impl AsRawFd) -> Result<()> {
    let fd = pipe.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error()).context("Cannot make pipe nonblocking");
    }
    Ok(())
}

extern "C" fn stop(_: i32) {
    STOP.store(true, Ordering::Relaxed);
}

pub fn install_signal_handlers() -> Result<()> {
    for signal in [libc::SIGINT, libc::SIGTERM] {
        ensure!(
            unsafe { libc::signal(signal, stop as *const () as libc::sighandler_t) }
                != libc::SIG_ERR,
            "Cannot install signal handler for {signal}: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

pub fn state_lock(name: &str) -> Result<File> {
    acquire_lock(name, libc::LOCK_EX)
}

pub fn shared_state_lock(name: &str) -> Result<File> {
    acquire_lock(name, libc::LOCK_SH)
}

fn acquire_lock(name: &str, mode: libc::c_int) -> Result<File> {
    let home = std::env::var_os("HOME").context("HOME is missing")?;
    let directory =
        std::path::PathBuf::from(home).join("Library/Application Support/tiny-switcher");
    std::fs::create_dir_all(&directory)?;
    let path = directory.join(name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)?;
    ensure!(
        file.metadata()?.uid() == unsafe { libc::getuid() },
        "State lock has a different owner"
    );
    ensure!(
        unsafe { libc::flock(file.as_raw_fd(), mode | libc::LOCK_NB) } == 0,
        "{name} is already locked or unavailable"
    );
    // Never unlink a held lock: another process could otherwise lock a new inode.
    Ok(file)
}

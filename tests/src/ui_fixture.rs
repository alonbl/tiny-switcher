use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::path::Path;
use std::time::{Duration, Instant};

fn wait_for_release(directory: &Path, deadline: Instant) -> std::io::Result<()> {
    while !directory.join("release").try_exists()? {
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "UI fixture was not released",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [mode, directory] = arguments.as_slice() else {
        return Err("Expected fixture mode and directory".into());
    };
    let mode = mode.to_str().ok_or("Invalid fixture mode")?;
    let directory = Path::new(directory);
    let deadline = Instant::now() + Duration::from_secs(10);
    if matches!(mode, "blocked-pipes" | "hold-after-eof") {
        unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
    }
    let mut stdout = std::fs::File::from(std::io::stdout().as_fd().try_clone_to_owned()?);
    // Even a failed test must not leave a fixture blocked on a full pipe.
    for fd in [stdout.as_raw_fd(), std::io::stdin().as_raw_fd()] {
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    let bytes: Vec<u8> = match mode {
        "no-ready" => vec![],
        "partial" | "truncated" => b"REA".to_vec(),
        "malformed" => b"not a response\n".to_vec(),
        "invalid-utf8" => vec![0xff, b'\n'],
        "oversized" => vec![b'x'; 1024 * 1024 + 1],
        "early-exit" => std::process::exit(23),
        "clean-eof" => b"READY\n".to_vec(),
        "quit" => b"READY\nQUIT\n".to_vec(),
        "bad-response" | "bad-response-and-exit" => b"READY\ninvalid\n".to_vec(),
        "duplicate-ready" => b"READY\nREADY\n".to_vec(),
        "fragmented" | "blocked-pipes" | "hold-after-eof" | "exit-after-release" => {
            b"READY\n".to_vec()
        }
        _ => return Err("Unknown UI fixture mode".into()),
    };
    let mut remaining = bytes.as_slice();
    while !remaining.is_empty() {
        if Instant::now() >= deadline {
            return Err("UI fixture output timed out".into());
        }
        let count = if mode == "fragmented" {
            1
        } else {
            remaining.len()
        };
        match stdout.write(&remaining[..count]) {
            Ok(count) => remaining = &remaining[count..],
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    if mode == "bad-response-and-exit" {
        std::process::exit(23);
    }
    if matches!(mode, "truncated" | "clean-eof" | "quit") {
        return Ok(());
    }
    if matches!(mode, "blocked-pipes" | "exit-after-release") {
        wait_for_release(directory, deadline)?;
        if mode == "exit-after-release" {
            std::process::exit(23);
        }
        return Ok(());
    }
    let mut bytes = [0; 8192];
    loop {
        if Instant::now() >= deadline {
            return Err("UI fixture input timed out".into());
        }
        match std::io::stdin().read(&mut bytes) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::write(directory.join("eof"), b"received")?;
    if mode == "hold-after-eof" {
        wait_for_release(directory, deadline)?;
    }
    Ok(())
}

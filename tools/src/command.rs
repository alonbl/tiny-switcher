use std::io::{ErrorKind, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::STOP;
use anyhow::{Context, Result, ensure};
use tiny_switcher_common::nonblocking;

const POLL_INTERVAL: Duration = Duration::from_millis(10);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_OUTPUT: usize = 1024 * 1024;
static CHILD_EXIT_UNCONFIRMED: AtomicBool = AtomicBool::new(false);

pub(crate) fn ensure_children_stopped() -> Result<()> {
    ensure!(
        !CHILD_EXIT_UNCONFIRMED.load(Ordering::Relaxed),
        "Subprocess exit is unconfirmed; preserving temporary files and Keychains"
    );
    Ok(())
}

pub fn checked_command(command: &mut Command) -> Result<Output> {
    checked_with(command, COMMAND_TIMEOUT, || STOP.load(Ordering::Relaxed))
}

pub(crate) fn checked_cleanup(command: &mut Command) -> Result<Output> {
    checked_with(command, Duration::from_secs(30), || false)
}

fn checked_with(
    command: &mut Command,
    timeout: Duration,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Output> {
    ensure_children_stopped()?;
    ensure!(!cancelled(), "Operation interrupted");
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Cannot execute {program}"))?;
    let result = (|| {
        let stdout = child.stdout.as_mut().context("Subprocess stdout missing")?;
        nonblocking(stdout)?;
        let stderr = child.stderr.as_mut().context("Subprocess stderr missing")?;
        nonblocking(stderr)?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let deadline = Instant::now() + timeout;
        loop {
            ensure!(!cancelled(), "{program}: operation interrupted");
            ensure!(
                Instant::now() < deadline,
                "{program} timed out after {timeout:?}"
            );
            let stdout_closed = drain(child.stdout.as_mut().unwrap(), &mut stdout)?;
            let stderr_closed = drain(child.stderr.as_mut().unwrap(), &mut stderr)?;
            if let Some(status) = child.try_wait().context("Cannot wait for subprocess")?
                && stdout_closed
                && stderr_closed
            {
                return Ok(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    })();
    let output = match result {
        Ok(output) => output,
        Err(error) => {
            if let Err(shutdown) = stop_child(&mut child) {
                CHILD_EXIT_UNCONFIRMED.store(true, Ordering::Relaxed);
                return Err(error.context(format!("{shutdown:#}")));
            }
            return Err(error);
        }
    };
    ensure!(
        output.status.success(),
        "{program} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output)
}

fn drain(pipe: &mut impl Read, output: &mut Vec<u8>) -> Result<bool> {
    let mut bytes = [0; 4096];
    for _ in 0..16 {
        match pipe.read(&mut bytes) {
            Ok(0) => return Ok(true),
            Ok(count) => {
                ensure!(
                    output.len() + count <= MAX_OUTPUT,
                    "Subprocess output exceeds 1 MiB"
                );
                output.extend_from_slice(&bytes[..count]);
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error).context("Cannot read subprocess output"),
        }
    }
    Ok(false)
}

fn stop_child(child: &mut Child) -> Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    let pid = child.id();
    if unsafe { libc::kill(pid as i32, libc::SIGTERM) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error).with_context(|| format!("Cannot stop owned subprocess PID {pid}"));
        }
    }
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "Owned subprocess PID {pid} did not exit after SIGTERM; no force-kill was attempted"
        );
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
#[path = "../tests/unit/command.rs"]
mod tests;

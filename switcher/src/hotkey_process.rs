use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use crate::{HotkeyGuardMessage, STOP};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_READY_BYTES: usize = 1024;

pub(super) struct Guard {
    child: Child,
    shutdown_timeout: Duration,
}

impl Guard {
    pub fn start() -> Result<Self> {
        let executable = std::env::current_exe()?.with_file_name("tiny-switcher-hotkey-guard");
        Self::spawn(
            &mut Command::new(executable),
            STARTUP_TIMEOUT,
            SHUTDOWN_TIMEOUT,
        )
    }

    fn spawn(
        command: &mut Command,
        startup_timeout: Duration,
        shutdown_timeout: Duration,
    ) -> Result<Self> {
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| {
                format!(
                    "Cannot start native shortcut restoration helper {}",
                    command.get_program().to_string_lossy()
                )
            })?;
        let mut guard = Self {
            child,
            shutdown_timeout,
        };
        guard.await_ready(startup_timeout).with_context(|| {
            format!(
                "Native shortcut restoration helper PID {} did not become ready",
                guard.child.id()
            )
        })?;
        Ok(guard)
    }

    fn await_ready(&mut self, timeout: Duration) -> Result<()> {
        let mut stdout = self
            .child
            .stdout
            .take()
            .context("Shortcut guard stdout missing")?;
        let deadline = Instant::now() + timeout;
        let mut line = Vec::new();
        loop {
            ensure!(
                !STOP.load(Ordering::Relaxed),
                "Shortcut guard startup interrupted"
            );
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Timed out waiting for shortcut guard readiness"
            );
            ensure!(
                line.len() < MAX_READY_BYTES,
                "Shortcut guard readiness exceeds 1 KiB"
            );
            let mut descriptor = libc::pollfd {
                fd: stdout.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let milliseconds = remaining.min(POLL_INTERVAL).as_millis().max(1) as i32;
            let ready = unsafe { libc::poll(&mut descriptor, 1, milliseconds) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(error).context("Cannot poll shortcut guard readiness");
            }
            if ready == 0 {
                self.check_running()?;
                continue;
            }
            let mut byte = [0];
            match stdout.read(&mut byte) {
                Ok(0) => bail!("Shortcut guard closed stdout before a complete readiness message"),
                Ok(_) => line.push(byte[0]),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error).context("Cannot read shortcut guard readiness"),
            }
            if byte[0] == b'\n' {
                let _: HotkeyGuardMessage = serde_json::from_slice(&line)
                    .context("Invalid shortcut guard readiness message")?;
                return self.check_running();
            }
        }
    }

    pub fn check_running(&mut self) -> Result<()> {
        if let Some(status) = self
            .child
            .try_wait()
            .context("Cannot inspect shortcut guard")?
        {
            bail!(
                "Native shortcut restoration helper PID {} exited unexpectedly: {status}",
                self.child.id()
            );
        }
        Ok(())
    }

    pub(super) fn shutdown(&mut self) -> Result<()> {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + self.shutdown_timeout;
        loop {
            if let Some(status) = self
                .child
                .try_wait()
                .context("Cannot join shortcut guard")?
            {
                ensure!(
                    status.success(),
                    "Shortcut restoration helper failed: {status}"
                );
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Timed out waiting for shortcut restoration helper PID {}; \
                 EOF sent, no force-kill attempted; shortcut restoration is unconfirmed",
                self.child.id()
            );
            std::thread::sleep(remaining.min(POLL_INTERVAL));
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if self.child.stdin.is_some()
            && let Err(error) = self.shutdown()
        {
            eprintln!("tiny-switcher: {error:#}");
        }
    }
}

#[cfg(test)]
#[path = "../../tests/src/hotkey_process.rs"]
mod tests;

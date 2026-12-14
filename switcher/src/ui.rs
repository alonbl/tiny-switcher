use std::collections::VecDeque;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tiny_switcher_common::nonblocking;

use crate::{
    Event, STOP,
    model::{Entry, Mode, Session},
    native::{Permission, Permissions},
};

const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

fn read_line(reader: &mut impl BufRead, cancelled: &AtomicBool) -> Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let bytes = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(POLL_INTERVAL);
                continue;
            }
            Err(error) => return Err(error).context("Cannot read UI pipe"),
        };
        if bytes.is_empty() {
            ensure!(line.is_empty(), "Truncated UI message at EOF");
            return Ok(None);
        }
        let newline = bytes.iter().position(|byte| *byte == b'\n');
        let length = newline.unwrap_or(bytes.len());
        ensure!(
            length <= MAX_MESSAGE_BYTES - line.len(),
            "UI response exceeds 1 MiB"
        );
        line.extend_from_slice(&bytes[..length]);
        reader.consume(length + usize::from(newline.is_some()));
        if newline.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return String::from_utf8(line)
                .context("UI response is not valid UTF-8")
                .map(Some);
        }
    }
}

fn write_message(writer: &mut impl Write, mut bytes: &[u8], cancelled: &AtomicBool) -> Result<()> {
    while !bytes.is_empty() && !cancelled.load(Ordering::Relaxed) {
        match writer.write(bytes) {
            Ok(0) => bail!("UI pipe write returned zero"),
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(POLL_INTERVAL);
            }
            Err(error) => return Err(error).context("Cannot write UI pipe"),
        }
    }
    Ok(())
}

fn notify_closed(sender: &SyncSender<Event>) {
    if sender.try_send(Event::UiClosed).is_err() {
        STOP.store(true, Ordering::Relaxed);
    }
}

#[derive(Serialize)]
#[serde(tag = "command", rename_all = "lowercase")]
enum Message<'a> {
    Show {
        generation: u64,
        mode: Mode,
        selected: usize,
        entries: &'a [Entry],
    },
    Hide,
    Resetpreviews,
    Permissions {
        input_monitoring_required: bool,
    },
    Error {
        message: &'a str,
    },
    Notice {
        message: &'a str,
    },
    Favicons {
        generation: u64,
        icons: &'a [crate::favicons::Icon],
    },
    Faviconaccess {
        available: bool,
    },
}

fn encode(message: Message<'_>) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&message)?;
    ensure!(bytes.len() <= MAX_MESSAGE_BYTES, "UI message exceeds 1 MiB");
    bytes.push(b'\n');
    Ok(bytes)
}

fn favicon_messages(generation: u64, icons: &[crate::favicons::Icon]) -> Result<VecDeque<Vec<u8>>> {
    let overhead = encode(Message::Favicons {
        generation,
        icons: &[],
    })?
    .len()
        - 1;
    let mut frames = VecDeque::new();
    let mut start = 0;
    let mut size = overhead;
    for (index, icon) in icons.iter().enumerate() {
        let length = serde_json::to_vec(icon)?.len();
        ensure!(
            overhead + length <= MAX_MESSAGE_BYTES,
            "Favicon exceeds IPC message limit"
        );
        let separator = usize::from(index > start);
        if size + separator + length > MAX_MESSAGE_BYTES {
            frames.push_back(encode(Message::Favicons {
                generation,
                icons: &icons[start..index],
            })?);
            start = index;
            size = overhead;
        }
        size += usize::from(index > start) + length;
    }
    if start < icons.len() {
        frames.push_back(encode(Message::Favicons {
            generation,
            icons: &icons[start..],
        })?);
    }
    Ok(frames)
}

fn flush_favicon_frame(
    pending: &mut VecDeque<Vec<u8>>,
    sender: &SyncSender<Vec<u8>>,
) -> Result<()> {
    if let Some(bytes) = pending.pop_front() {
        match sender.try_send(bytes) {
            Ok(()) => {}
            Err(TrySendError::Full(bytes)) => pending.push_front(bytes),
            Err(TrySendError::Disconnected(_)) => bail!("UI channel closed"),
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MouseCommand {
    Select,
    Close,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MouseAction {
    pub command: MouseCommand,
    pub generation: u64,
    pub pid: i32,
    pub window_id: Option<u32>,
}

impl MouseAction {
    fn parse(line: &str) -> Result<Self> {
        let action: Self = serde_json::from_str(line)?;
        ensure!(
            action.generation > 0 && action.pid > 0 && action.window_id != Some(0),
            "Invalid switcher mouse target"
        );
        Ok(action)
    }
}

pub struct Ui {
    child: Child,
    outgoing: Option<SyncSender<Vec<u8>>>,
    writer: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
    shutdown_timeout: Duration,
    generation: u64,
    visible: bool,
    pending_favicons: VecDeque<Vec<u8>>,
}

impl Ui {
    pub fn start(sender: SyncSender<Event>) -> Result<Self> {
        let executable = std::env::current_exe()?.with_file_name("tiny-switcher-ui");
        Self::spawn(
            &mut Command::new(executable),
            sender,
            STARTUP_TIMEOUT,
            SHUTDOWN_TIMEOUT,
        )
    }

    fn spawn(
        command: &mut Command,
        sender: SyncSender<Event>,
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
                    "Cannot launch {}. Build the CMake app target.",
                    command.get_program().to_string_lossy()
                )
            })?;
        // Establish child ownership before any fallible pipe setup.
        let mut ui = Self {
            child,
            outgoing: None,
            writer: None,
            reader: None,
            cancelled: Arc::new(AtomicBool::new(false)),
            shutdown_timeout,
            generation: 0,
            visible: false,
            pending_favicons: VecDeque::new(),
        };
        let mut stdin = ui.child.stdin.take().context("UI stdin pipe missing")?;
        let stdout = ui.child.stdout.take().context("UI stdout pipe missing")?;
        nonblocking(&stdin)?;
        nonblocking(&stdout)?;
        let (outgoing, messages) = sync_channel::<Vec<u8>>(16);
        let cancelled = Arc::clone(&ui.cancelled);
        let writer_sender = sender.clone();
        ui.outgoing = Some(outgoing);
        ui.writer = Some(std::thread::spawn(move || {
            for bytes in messages {
                if cancelled.load(Ordering::Relaxed) {
                    break;
                }
                if let Err(error) = write_message(&mut stdin, &bytes, &cancelled) {
                    eprintln!("tiny-switcher: UI write failed: {error:#}");
                    notify_closed(&writer_sender);
                    break;
                }
            }
            // Closing stdin tells the UI to retire its panel and exit.
        }));
        let (ready_tx, ready_rx) = sync_channel(1);
        let cancelled = Arc::clone(&ui.cancelled);
        ui.reader = Some(std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut ready = false;
            loop {
                let line = match read_line(&mut reader, &cancelled) {
                    Ok(Some(line)) => line,
                    Ok(None) => break,
                    Err(error) => {
                        let message = format!("{error:#}");
                        eprintln!("tiny-switcher: UI pipe failed: {message}");
                        let _ = ready_tx.try_send(Err(message));
                        break;
                    }
                };
                match line.as_str() {
                    "READY" => {
                        if ready || ready_tx.try_send(Ok(())).is_err() {
                            eprintln!("tiny-switcher: duplicate or late UI readiness");
                            break;
                        }
                        ready = true;
                    }
                    "QUIT" => break,
                    "REQUEST_FAVICON_ACCESS" => {
                        if let Err(error) = sender.try_send(Event::RequestFaviconAccess) {
                            eprintln!("tiny-switcher: cannot request favicon access: {error}");
                            STOP.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    "REQUEST_ACCESSIBILITY" | "REQUEST_INPUT_MONITORING" => {
                        let permission = if line == "REQUEST_ACCESSIBILITY" {
                            Permission::Accessibility
                        } else {
                            Permission::InputMonitoring
                        };
                        if let Err(error) = sender.try_send(Event::RequestPermission(permission)) {
                            eprintln!("tiny-switcher: cannot queue permission request: {error}");
                            STOP.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    line => match MouseAction::parse(line) {
                        Ok(action) => {
                            if let Err(error) = sender.try_send(Event::Mouse(action)) {
                                eprintln!("tiny-switcher: cannot queue mouse action: {error}");
                                STOP.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        Err(error) => {
                            let message = format!("Invalid UI response: {error:#}");
                            eprintln!("tiny-switcher: {message}");
                            let _ = ready_tx.try_send(Err(message));
                            break;
                        }
                    },
                }
            }
            notify_closed(&sender);
        }));
        ready_rx
            .recv_timeout(startup_timeout)
            .context("UI did not report ready")?
            .map_err(anyhow::Error::msg)?;
        Ok(ui)
    }

    fn send(&mut self, message: Message<'_>) -> Result<()> {
        if let Some(status) = self.child.try_wait()? {
            bail!("UI exited: {status}");
        }
        let bytes = encode(message)?;
        self.outgoing
            .as_ref()
            .context("UI channel closed")?
            .try_send(bytes)
            .context("UI queue is full or closed")?;
        Ok(())
    }

    pub fn show(&mut self, session: &Session) -> Result<()> {
        if !self.visible {
            self.pending_favicons.clear();
            self.generation = self
                .generation
                .checked_add(1)
                .context("UI generation exhausted")?;
        }
        self.visible = true;
        crate::input::set_overlay_open(true);
        self.send(Message::Show {
            generation: self.generation,
            mode: session.mode,
            selected: session.selected,
            entries: &session.entries,
        })
    }
    pub fn hide(&mut self) -> Result<()> {
        self.pending_favicons.clear();
        self.visible = false;
        crate::input::set_overlay_open(false);
        self.send(Message::Hide)
    }
    pub fn reset_previews(&mut self) -> Result<()> {
        self.send(Message::Resetpreviews)
    }
    pub fn permissions(&mut self, permissions: Permissions, tap_unavailable: bool) -> Result<()> {
        self.send(Message::Permissions {
            input_monitoring_required: permissions.missing_permission(tap_unavailable)
                == Some(Permission::InputMonitoring),
        })
    }
    pub fn error(&mut self, message: &str) -> Result<()> {
        self.pending_favicons.clear();
        self.visible = false;
        crate::input::set_overlay_open(false);
        self.send(Message::Error { message })
    }

    pub fn notice(&mut self, message: &str) -> Result<()> {
        self.send(Message::Notice { message })
    }

    pub fn accepts(&self, generation: u64) -> bool {
        self.visible && self.generation == generation
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn favicons(&mut self, generation: u64, icons: &[crate::favicons::Icon]) -> Result<()> {
        self.pending_favicons = favicon_messages(generation, icons)?;
        Ok(())
    }

    pub fn flush_favicons(&mut self) -> Result<()> {
        flush_favicon_frame(
            &mut self.pending_favicons,
            self.outgoing.as_ref().context("UI channel closed")?,
        )
    }

    pub fn favicon_access(&mut self, available: bool) -> Result<()> {
        self.send(Message::Faviconaccess { available })
    }
}

impl Ui {
    fn wait_for_exit(&mut self) -> Result<bool> {
        let deadline = Instant::now() + self.shutdown_timeout;
        loop {
            if self.child.try_wait()?.is_some() {
                return Ok(true);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(false);
            }
            std::thread::sleep(remaining.min(POLL_INTERVAL));
        }
    }

    fn shutdown(&mut self) -> Result<()> {
        self.outgoing.take();
        drop(self.child.stdin.take());
        let exited = self.wait_for_exit();
        // A child (or an inherited pipe in its descendant) can keep either pipe
        // blocked indefinitely. Cancel nonblocking I/O before joining, even on error.
        self.cancelled.store(true, Ordering::Relaxed);
        for thread in [&mut self.writer, &mut self.reader] {
            if let Some(thread) = thread.take()
                && thread.join().is_err()
            {
                eprintln!("tiny-switcher: UI transport thread panicked");
            }
        }
        if exited? || self.child.try_wait()?.is_some() {
            return Ok(());
        }
        eprintln!(
            "tiny-switcher: UI did not exit after closing transport; sending SIGTERM to owned child {}",
            self.child.id()
        );
        if unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) } != 0 {
            return Err(std::io::Error::last_os_error()).context("UI SIGTERM failed");
        }
        ensure!(
            self.wait_for_exit()?,
            "UI PID {} did not exit; transport stopped, no force-kill attempted",
            self.child.id()
        );
        Ok(())
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        if let Err(error) = self.shutdown() {
            eprintln!("tiny-switcher: UI shutdown failed: {error:#}");
        }
    }
}

#[cfg(test)]
#[path = "../../tests/src/ui.rs"]
mod tests;

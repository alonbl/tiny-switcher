use crate::model::{InputSequence, PageId, SessionGeneration};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::num::NonZeroUsize;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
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
const SHOW_DELAY: Duration = Duration::from_millis(200);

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

fn notify_closed(sender: &SyncSender<Event>, cancelled: &AtomicBool) {
    cancelled.store(true, Ordering::Release);
    if sender.try_send(Event::UiClosed).is_err() {
        STOP.store(true, Ordering::Relaxed);
    }
}

#[derive(Serialize)]
pub struct PageBinding {
    pub pid: i32,
    pub window_id: u32,
    pub page_id: Option<PageId>,
}

#[derive(Serialize)]
#[serde(tag = "command", rename_all = "lowercase")]
enum Message<'a> {
    Select {
        generation: SessionGeneration,
        selected: usize,
    },
    Prepare {
        generation: SessionGeneration,
        mode: Mode,
        selected: usize,
        entries: &'a [Entry],
    },
    Show {
        generation: SessionGeneration,
        #[serde(skip_serializing_if = "Option::is_none")]
        shortcut_ns: Option<u64>,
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
    Pages {
        generation: SessionGeneration,
        pages: &'a [PageBinding],
    },
    Favicons {
        generation: SessionGeneration,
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

struct FaviconBatch {
    generation: SessionGeneration,
    icons: VecDeque<crate::favicons::Icon>,
}

#[derive(Default)]
struct FaviconQueue {
    pending: Mutex<Option<FaviconBatch>>,
}

impl FaviconQueue {
    fn replace(&self, batch: Option<FaviconBatch>) -> Result<()> {
        let retired = std::mem::replace(
            &mut *self
                .pending
                .lock()
                .map_err(|_| anyhow::anyhow!("Favicon queue poisoned"))?,
            batch,
        );
        drop(retired);
        Ok(())
    }

    fn next_frame(&self, messages: &Receiver<Frame>) -> Result<Option<Vec<u8>>> {
        let next = {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| anyhow::anyhow!("Favicon queue poisoned"))?;
            // The producer sends page bindings before publishing icons under this lock.
            // Check controls here so a new batch cannot slip between the two reads.
            match messages.try_recv() {
                Ok(frame) => {
                    drop(pending);
                    return frame.take().map(Some);
                }
                Err(TryRecvError::Disconnected) => return Ok(None),
                Err(TryRecvError::Empty) => {}
            }
            pending.as_mut().and_then(|batch| {
                let icon = batch.icons.pop_front()?;
                if batch.icons.is_empty() {
                    crate::emit(Event::FaviconBatchDrained(batch.generation));
                }
                Some((batch.generation, icon))
            })
        };
        next.map(|(generation, icon)| {
            encode(Message::Favicons {
                generation,
                icons: std::slice::from_ref(&icon),
            })
        })
        .transpose()
    }
}

type PendingSelection = Arc<Mutex<Option<Vec<u8>>>>;

enum Frame {
    Control(Vec<u8>),
    Selection(PendingSelection),
}

impl Frame {
    fn take(self) -> Result<Vec<u8>> {
        match self {
            Self::Control(bytes) => Ok(bytes),
            Self::Selection(slot) => slot
                .lock()
                .map_err(|_| anyhow::anyhow!("Selection queue poisoned"))?
                .take()
                .context("Selection already sent"),
        }
    }
}

fn write_messages(
    writer: &mut impl Write,
    messages: Receiver<Frame>,
    favicons: &FaviconQueue,
    cancelled: &AtomicBool,
) -> Result<()> {
    while !cancelled.load(Ordering::Relaxed) {
        let bytes = match favicons.next_frame(&messages)? {
            Some(bytes) => bytes,
            None => match messages.recv_timeout(POLL_INTERVAL) {
                Ok(frame) => frame.take()?,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            },
        };
        write_message(writer, &bytes, cancelled)?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseCommand {
    Select,
    Close,
}

#[derive(Debug)]
pub struct MouseAction {
    pub command: MouseCommand,
    pub generation: SessionGeneration,
    pub pid: i32,
    pub window_id: Option<u32>,
    pub sequence: InputSequence,
}

enum Response {
    Ready,
    Quit,
    Event(Event),
}

impl Response {
    fn parse(line: &str) -> Result<Self> {
        Ok(match line {
            "READY" => Self::Ready,
            "QUIT" => Self::Quit,
            "REQUEST_FAVICON_ACCESS" => Self::Event(Event::RequestFaviconAccess),
            "REQUEST_ACCESSIBILITY" => {
                Self::Event(Event::RequestPermission(Permission::Accessibility))
            }
            "REQUEST_INPUT_MONITORING" => {
                Self::Event(Event::RequestPermission(Permission::InputMonitoring))
            }
            _ => Self::Event(StructuredResponse::parse(line)?),
        })
    }
}

fn read_responses(
    reader: &mut impl BufRead,
    sender: &SyncSender<Event>,
    ready: SyncSender<Result<(), String>>,
    cancelled: &AtomicBool,
    shutting_down: &AtomicBool,
) -> Result<()> {
    let mut next = || {
        read_line(reader, cancelled)?
            .as_deref()
            .map(Response::parse)
            .transpose()
            .context("Invalid UI response")
    };
    let startup = next().and_then(|response| {
        ensure!(
            matches!(response, Some(Response::Ready)),
            "UI did not report ready"
        );
        Ok(())
    });
    ready
        .try_send(
            startup
                .as_ref()
                .map(|_| ())
                .map_err(|error| format!("{error:#}")),
        )
        .map_err(|_| anyhow::anyhow!("Late UI readiness"))?;
    startup?;
    while let Some(response) = next()? {
        match response {
            Response::Ready => bail!("Duplicate UI readiness"),
            Response::Quit => return Ok(()),
            Response::Event(event) => sender
                .try_send(event)
                .map_err(|error| anyhow::anyhow!("Cannot queue UI response: {error}"))?,
        }
    }
    ensure!(
        shutting_down.load(Ordering::Acquire) || cancelled.load(Ordering::Acquire),
        "UI closed stdout without QUIT (unexpected EOF)"
    );
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "lowercase", deny_unknown_fields)]
enum StructuredResponse {
    Select {
        generation: SessionGeneration,
        pid: i32,
        window_id: Option<u32>,
    },
    Close {
        generation: SessionGeneration,
        pid: i32,
        window_id: Option<u32>,
    },
    Layout {
        generation: SessionGeneration,
        columns: NonZeroUsize,
    },
    Retryfavicons {
        generation: SessionGeneration,
        page_id: PageId,
    },
}

impl StructuredResponse {
    fn parse(line: &str) -> Result<Event> {
        let action = match serde_json::from_str::<Self>(line)? {
            Self::Retryfavicons {
                generation,
                page_id,
            } => {
                return Ok(Event::RetryFavicons(generation, page_id));
            }
            Self::Select {
                generation,
                pid,
                window_id,
            } => MouseAction {
                command: MouseCommand::Select,
                generation,
                pid,
                window_id,
                sequence: crate::input::next_sequence()?,
            },
            Self::Close {
                generation,
                pid,
                window_id,
            } => MouseAction {
                command: MouseCommand::Close,
                generation,
                pid,
                window_id,
                sequence: crate::input::next_sequence()?,
            },
            Self::Layout {
                generation,
                columns,
            } => {
                ensure!(columns.get() <= 256, "Invalid switcher layout");
                return Ok(Event::Layout {
                    generation,
                    columns,
                });
            }
        };
        ensure!(
            action.pid > 0 && action.window_id != Some(0),
            "Invalid switcher mouse target"
        );
        Ok(Event::Mouse(action))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presentation {
    Idle(SessionGeneration),
    Preparing(SessionGeneration, Instant),
    Visible(SessionGeneration),
}

pub struct Ui {
    child: Child,
    outgoing: Option<SyncSender<Frame>>,
    pending_selection: Option<PendingSelection>,
    writer: Option<JoinHandle<Result<()>>>,
    reader: Option<JoinHandle<Result<()>>>,
    shutting_down: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    shutdown_timeout: Duration,
    presentation: Presentation,
    shortcut_ns: Option<u64>,
    favicons: Arc<FaviconQueue>,
}

impl Ui {
    pub fn closed(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub fn start(sender: SyncSender<Event>) -> Result<Self> {
        let executable = std::env::current_exe()?.with_file_name("tiny-switcher-ui");
        Self::spawn(
            &mut Command::new(executable),
            sender,
            STARTUP_TIMEOUT,
            SHUTDOWN_TIMEOUT,
        )
    }

    pub(crate) fn spawn(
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
            pending_selection: None,
            writer: None,
            reader: None,
            shutting_down: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
            shutdown_timeout,
            presentation: Presentation::Idle(SessionGeneration::INITIAL),
            shortcut_ns: None,
            favicons: Arc::new(FaviconQueue::default()),
        };
        let mut stdin = ui.child.stdin.take().context("UI stdin pipe missing")?;
        let stdout = ui.child.stdout.take().context("UI stdout pipe missing")?;
        nonblocking(&stdin)?;
        nonblocking(&stdout)?;
        let (outgoing, messages) = sync_channel(16);
        let cancelled = Arc::clone(&ui.cancelled);
        let favicons = Arc::clone(&ui.favicons);
        let writer_sender = sender.clone();
        ui.outgoing = Some(outgoing);
        ui.writer = Some(std::thread::spawn(move || {
            let result = write_messages(&mut stdin, messages, &favicons, &cancelled);
            if result.is_err() {
                notify_closed(&writer_sender, &cancelled);
            }
            // Closing stdin tells the UI to retire its panel and exit.
            result.context("UI write failed")
        }));
        let (ready_tx, ready_rx) = sync_channel(1);
        let cancelled = Arc::clone(&ui.cancelled);
        let shutting_down = Arc::clone(&ui.shutting_down);
        ui.reader = Some(std::thread::spawn(move || {
            let result = read_responses(
                &mut BufReader::new(stdout),
                &sender,
                ready_tx,
                &cancelled,
                &shutting_down,
            );
            notify_closed(&sender, &cancelled);
            result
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
        let selection = matches!(message, Message::Select { .. });
        let bytes = encode(message)?;
        let sender = self.outgoing.as_ref().context("UI channel closed")?;
        // Only consecutive selections may share a slot. A control frame is a barrier.
        if selection {
            if let Some(slot) = &self.pending_selection {
                let mut pending = slot
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Selection queue poisoned"))?;
                if pending.is_some() {
                    *pending = Some(bytes);
                    return Ok(());
                }
            }
            let slot = Arc::new(Mutex::new(Some(bytes)));
            sender
                .try_send(Frame::Selection(slot.clone()))
                .context("UI queue is full or closed")?;
            self.pending_selection = Some(slot);
        } else {
            self.pending_selection = None;
            sender
                .try_send(Frame::Control(bytes))
                .context("UI queue is full or closed")?;
        }
        Ok(())
    }

    pub fn record_shortcut(&mut self, uptime_ns: u64) {
        self.shortcut_ns = (std::env::var_os("TINY_SWITCHER_PERF").as_deref()
            == Some("1".as_ref()))
        .then_some(uptime_ns);
    }

    pub fn begin_session(&mut self, session: &Session, now: Instant) -> Result<()> {
        let Presentation::Idle(last) = self.presentation else {
            anyhow::bail!("UI session already active");
        };
        let generation = last.next().context("UI generation exhausted")?;
        self.favicons.replace(None)?;
        self.presentation = Presentation::Preparing(generation, now + SHOW_DELAY);
        crate::input::set_overlay_open(true);
        self.update_snapshot(session)
    }

    pub fn select(&mut self, session: &Session) -> Result<()> {
        ensure!(self.accepts(self.generation()), "No active UI session");
        ensure!(
            session.selected < session.entries.len(),
            "Invalid selection"
        );
        self.send(Message::Select {
            generation: self.generation(),
            selected: session.selected,
        })
    }

    pub fn update_snapshot(&mut self, session: &Session) -> Result<()> {
        self.send(match self.presentation {
            Presentation::Idle(_) => anyhow::bail!("No active UI session"),
            Presentation::Preparing(generation, _) => Message::Prepare {
                generation,
                mode: session.mode,
                selected: session.selected,
                entries: &session.entries,
            },
            Presentation::Visible(generation) => Message::Show {
                generation,
                shortcut_ns: self.shortcut_ns,
                mode: session.mode,
                selected: session.selected,
                entries: &session.entries,
            },
        })
    }

    pub fn reveal(&mut self, session: &Session, now: Instant, command_down: bool) -> Result<()> {
        if command_down
            && !session.is_committing()
            && let Presentation::Preparing(generation, due) = self.presentation
            && now > due
        {
            self.presentation = Presentation::Visible(generation);
            self.update_snapshot(session)?;
        }
        Ok(())
    }

    pub fn hide(&mut self) -> Result<()> {
        self.retire(Message::Hide)
    }

    fn retire(&mut self, message: Message<'_>) -> Result<()> {
        self.presentation = Presentation::Idle(self.generation());
        crate::input::set_overlay_open(false);
        self.favicons.replace(None)?;
        self.send(message)
    }

    pub fn start_replacement(&mut self) -> Result<()> {
        let next = self
            .generation()
            .next()
            .context("UI generation exhausted")?;
        self.presentation = match self.presentation {
            Presentation::Idle(_) => anyhow::bail!("No session to replace"),
            Presentation::Preparing(_, due) => Presentation::Preparing(next, due),
            Presentation::Visible(_) => Presentation::Visible(next),
        };
        self.favicons.replace(None)?;
        // Retire old clicks and layout replies before waiting for the new mode's focus.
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
        self.retire(Message::Error { message })
    }

    pub fn notice(&mut self, message: &str) -> Result<()> {
        self.send(Message::Notice { message })
    }

    pub fn accepts(&self, generation: SessionGeneration) -> bool {
        !matches!(self.presentation, Presentation::Idle(_)) && self.generation() == generation
    }

    pub fn generation(&self) -> SessionGeneration {
        match self.presentation {
            Presentation::Idle(g) | Presentation::Preparing(g, _) | Presentation::Visible(g) => g,
        }
    }

    pub fn pages(&mut self, pages: &[PageBinding]) -> Result<()> {
        if pages.is_empty() {
            return Ok(());
        }
        self.send(Message::Pages {
            generation: self.generation(),
            pages,
        })
    }

    pub fn favicons(
        &mut self,
        generation: SessionGeneration,
        icons: Vec<crate::favicons::Icon>,
    ) -> Result<()> {
        self.favicons.replace(Some(FaviconBatch {
            generation,
            icons: icons.into(),
        }))
    }

    pub fn favicon_access(&mut self, available: bool) -> Result<()> {
        self.send(Message::Faviconaccess { available })
    }
}

impl Ui {
    fn wait_for_exit(&mut self) -> Result<Option<ExitStatus>> {
        let deadline = Instant::now() + self.shutdown_timeout;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(Some(status));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(None);
            }
            std::thread::sleep(remaining.min(POLL_INTERVAL));
        }
    }

    pub(crate) fn shutdown(&mut self) -> Result<()> {
        self.shutting_down.store(true, Ordering::Release);
        self.outgoing.take();
        drop(self.child.stdin.take());
        let exited = self.wait_for_exit();
        // A child (or an inherited pipe in its descendant) can keep either pipe
        // blocked indefinitely. Cancel nonblocking I/O before joining, even on error.
        self.cancelled.store(true, Ordering::Relaxed);
        let transport = join_transport(
            [self.writer.take(), self.reader.take()]
                .into_iter()
                .flatten(),
        );
        let status = if let Some(status) = exited? {
            status
        } else if let Some(status) = self.child.try_wait()? {
            status
        } else {
            eprintln!(
                "tiny-switcher: UI did not exit after closing transport; sending SIGTERM to owned child {}",
                self.child.id()
            );
            if unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) } != 0 {
                return Err(std::io::Error::last_os_error()).context("UI SIGTERM failed");
            }
            self.wait_for_exit()?.with_context(|| {
                format!(
                    "UI PID {} did not exit; transport stopped, no force-kill attempted",
                    self.child.id()
                )
            })?
        };
        if !status.success() {
            transport.with_context(|| format!("UI exited: {status}"))?;
            bail!("UI exited: {status}");
        }
        transport
    }
}

fn join_transport(threads: impl IntoIterator<Item = JoinHandle<Result<()>>>) -> Result<()> {
    let mut failures = Vec::new();
    for thread in threads {
        match thread.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => failures.push(format!("{error:#}")),
            Err(_) => failures.push("UI transport thread panicked".into()),
        }
    }
    ensure!(failures.is_empty(), "{}", failures.join("; "));
    Ok(())
}

impl Drop for Ui {
    fn drop(&mut self) {
        if self.shutting_down.load(Ordering::Relaxed)
            && self.child.try_wait().is_ok_and(|status| status.is_some())
        {
            return;
        }
        if let Err(error) = self.shutdown() {
            eprintln!("tiny-switcher: UI shutdown failed: {error:#}");
        }
    }
}

#[cfg(test)]
#[path = "../../tests/src/ui.rs"]
mod tests;

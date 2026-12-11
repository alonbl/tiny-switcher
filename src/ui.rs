use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    Event, STOP,
    model::{Entry, Mode, Session},
    native::{Permission, Permissions},
};

pub fn capture_fixture() -> Result<()> {
    let executable = std::env::current_exe()?.with_file_name("tiny-switcher-ui");
    let status = Command::new(executable).arg("--capture-test").status()?;
    ensure!(status.success(), "Capture fixture failed: {status}");
    Ok(())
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
    generation: u64,
    visible: bool,
}

impl Ui {
    pub fn start(sender: SyncSender<Event>) -> Result<Self> {
        let executable = std::env::current_exe()?.with_file_name("tiny-switcher-ui");
        let mut child = Command::new(&executable)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| {
                format!(
                    "Cannot launch {}. Build the CMake app target.",
                    executable.display()
                )
            })?;
        let mut stdin = child.stdin.take().context("UI stdin pipe missing")?;
        let stdout = child.stdout.take().context("UI stdout pipe missing")?;
        let (outgoing, messages) = sync_channel::<Vec<u8>>(16);
        let writer = std::thread::spawn(move || {
            for bytes in messages {
                if let Err(error) = stdin.write_all(&bytes).and_then(|()| stdin.flush()) {
                    eprintln!("tiny-switcher: UI write failed: {error}");
                    STOP.store(true, Ordering::Relaxed);
                    break;
                }
            }
            // Closing stdin tells the UI to retire its panel and exit.
        });
        let (ready_tx, ready_rx) = sync_channel(1);
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) if line == "READY" => {
                        if ready_tx.try_send(()).is_err() {
                            eprintln!("tiny-switcher: duplicate or late UI readiness");
                        }
                    }
                    Ok(line) if line == "QUIT" => break,
                    Ok(line) if line == "REQUEST_FAVICON_ACCESS" => {
                        if let Err(error) = sender.try_send(Event::RequestFaviconAccess) {
                            eprintln!("tiny-switcher: cannot request favicon access: {error}");
                            STOP.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                    Ok(line)
                        if line == "REQUEST_ACCESSIBILITY"
                            || line == "REQUEST_INPUT_MONITORING" =>
                    {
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
                    Ok(line) => match MouseAction::parse(&line) {
                        Ok(action) => {
                            if let Err(error) = sender.try_send(Event::Mouse(action)) {
                                eprintln!("tiny-switcher: cannot queue mouse action: {error}");
                                STOP.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                        Err(error) => eprintln!("tiny-switcher: invalid UI response: {error:#}"),
                    },
                    Err(error) => {
                        eprintln!("tiny-switcher: UI pipe failed: {error}");
                        break;
                    }
                }
            }
            if sender.try_send(Event::UiClosed).is_err() {
                STOP.store(true, Ordering::Relaxed);
            }
        });
        let ui = Self {
            child,
            outgoing: Some(outgoing),
            writer: Some(writer),
            reader: Some(reader),
            generation: 0,
            visible: false,
        };
        ready_rx
            .recv_timeout(Duration::from_secs(10))
            .context("UI did not report ready")?;
        Ok(ui)
    }

    fn send(&mut self, message: Message<'_>) -> Result<()> {
        if let Some(status) = self.child.try_wait()? {
            bail!("UI exited: {status}");
        }
        let mut bytes = serde_json::to_vec(&message)?;
        ensure!(bytes.len() <= 1024 * 1024, "UI message exceeds 1 MiB");
        bytes.push(b'\n');
        self.outgoing
            .as_ref()
            .context("UI channel closed")?
            .try_send(bytes)
            .context("UI queue is full or closed")?;
        Ok(())
    }

    pub fn show(&mut self, session: &Session) -> Result<()> {
        if !self.visible {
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
        self.send(Message::Favicons { generation, icons })
    }

    pub fn favicon_access(&mut self, available: bool) -> Result<()> {
        self.send(Message::Faviconaccess { available })
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        self.outgoing.take();
        let mut deadline = Instant::now() + Duration::from_secs(2);
        let mut terminating = false;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }

                Ok(None) if !terminating => {
                    eprintln!(
                        "tiny-switcher: UI did not exit on EOF; sending SIGTERM to owned child {}",
                        self.child.id()
                    );
                    let result = unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
                    if result != 0 {
                        eprintln!(
                            "tiny-switcher: UI SIGTERM failed: {}",
                            std::io::Error::last_os_error()
                        );
                    }
                    terminating = true;
                    deadline = Instant::now() + Duration::from_secs(2);
                }
                Ok(None) => {
                    eprintln!(
                        "tiny-switcher: UI PID {} did not exit; no force-kill attempted",
                        self.child.id()
                    );
                    return;
                }
                Err(error) => {
                    eprintln!("tiny-switcher: UI status failed: {error}");
                    return;
                }
            }
        }
        for thread in [&mut self.writer, &mut self.reader] {
            if let Some(thread) = thread.take()
                && thread.join().is_err()
            {
                eprintln!("tiny-switcher: UI transport thread panicked");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_protocol_uses_exact_targets_and_rejects_invalid_commands() {
        let close =
            MouseAction::parse(r#"{"command":"close","generation":2,"pid":10,"window_id":42}"#)
                .unwrap();
        assert_eq!(close.command, MouseCommand::Close);
        assert_eq!(
            (close.generation, close.pid, close.window_id),
            (2, 10, Some(42))
        );
        let select = MouseAction::parse(r#"{"command":"select","generation":3,"pid":10}"#).unwrap();
        assert_eq!(select.command, MouseCommand::Select);
        assert_eq!(select.window_id, None);
        for invalid in [
            r#"{"command":"close","generation":0,"pid":10}"#,
            r#"{"command":"close","generation":1,"pid":-1}"#,
            r#"{"command":"close","generation":1,"pid":10,"window_id":0}"#,
            r#"{"command":"forcequit","generation":1,"pid":10}"#,
            r#"{"command":"close","generation":1,"pid":10,"index":2}"#,
        ] {
            assert!(MouseAction::parse(invalid).is_err());
        }
    }

    #[test]
    fn swift_helper_accepts_fragmented_unicode_and_exits_on_eof() -> Result<()> {
        let path = std::env::var_os("TINY_SWITCHER_TEST_UI")
            .context("Run tests through the CMake check target to build the Swift fixture")?;
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().context("fixture stdin")?;
        let stdout = child.stdout.take().context("fixture stdout")?;
        let (ready_tx, ready_rx) = sync_channel(1);
        let reader = std::thread::spawn(move || {
            let mut line = String::new();
            let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
            let _ = ready_tx.send(result);
        });
        let result = (|| -> Result<()> {
            ensure!(
                ready_rx.recv_timeout(Duration::from_secs(10))?? == "READY\n",
                "UI not ready"
            );
            for input_monitoring_required in [false, true] {
                let mut bytes = serde_json::to_vec(&Message::Permissions {
                    input_monitoring_required,
                })?;
                bytes.push(b'\n');
                stdin.write_all(&bytes)?;
            }
            let entries = [Entry {
                pid: std::process::id() as i32,
                window_id: None,
                title: "日本語\nA\tB".into(),
                app_name: "Fixture".into(),
                minimized: false,
                closed: false,
                fullscreen: None,
            }];
            let mut bytes = serde_json::to_vec(&Message::Show {
                generation: 1,
                mode: Mode::AllWindows,
                selected: 0,
                entries: &entries,
            })?;
            bytes.push(b'\n');
            for byte in bytes {
                stdin.write_all(&[byte])?;
            }
            stdin.write_all(b"{\"command\":\"hide\"}\n")?;
            drop(stdin);
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(status) = child.try_wait()? {
                    ensure!(status.success(), "UI fixture failed: {status}");
                    break;
                }
                ensure!(Instant::now() < deadline, "UI failed to exit on EOF");
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        })();
        if child.try_wait()?.is_none() {
            unsafe {
                libc::kill(child.id() as i32, libc::SIGTERM);
            }
            child.wait()?;
        }
        reader
            .join()
            .map_err(|_| anyhow::anyhow!("Fixture reader panicked"))?;
        result
    }
}

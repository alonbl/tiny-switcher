use super::*;
use crate::model::{CurrentEntry, CycleDirection};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{Receiver, TrySendError};

struct Fixture {
    directory: PathBuf,
    ui: Option<Ui>,
    events: Option<Receiver<Event>>,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = PathBuf::from(
            std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY")
                .expect("Run through the CMake check target"),
        )
        .join(format!(
            "ui-fixture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        Self {
            directory,
            ui: None,
            events: None,
        }
    }

    fn start(&mut self, mode: &str, startup: Duration, shutdown: Duration) -> Result<()> {
        let executable = std::env::var_os("TINY_SWITCHER_TEST_UI_FIXTURE")
            .context("Run through the CMake check target")?;
        self.spawn(
            Command::new(executable)
                .arg(mode)
                .arg(self.directory.clone()),
            startup,
            shutdown,
        )
    }

    fn spawn(
        &mut self,
        command: &mut Command,
        startup: Duration,
        shutdown: Duration,
    ) -> Result<()> {
        let (sender, events) = sync_channel(128);
        self.events = Some(events);
        self.ui = Some(Ui::spawn(command, sender, startup, shutdown)?);
        Ok(())
    }

    fn release(&self) {
        std::fs::write(self.directory.join("release"), b"release").unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.release();
        if let Some(mut ui) = self.ui.take() {
            ui.shutdown_timeout = Duration::from_secs(3);
            if let Err(error) = ui.shutdown() {
                eprintln!("UI fixture cleanup: {error:#}");
            }
        }
        std::fs::remove_dir_all(&self.directory).unwrap();
    }
}

fn enqueue(ui: &Ui, bytes: Vec<u8>) -> Result<()> {
    let mut bytes = Frame::Control(bytes);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match ui.outgoing.as_ref().unwrap().try_send(bytes) {
            Ok(()) => return Ok(()),
            Err(TrySendError::Full(returned)) => bytes = returned,
            Err(TrySendError::Disconnected(_)) => bail!("UI fixture pipe disconnected"),
        }
        ensure!(Instant::now() < deadline, "UI fixture write timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn shutdown_signal_overtakes_queued_commits() {
    let (sender, receiver) = sync_channel(512);
    let cancelled = AtomicBool::new(false);
    for _ in 0..300 {
        sender
            .try_send(Event::Input(
                crate::input::Input::new(crate::input::Action::Commit).unwrap(),
            ))
            .unwrap();
    }
    notify_closed(&sender, &cancelled);
    assert!(cancelled.load(Ordering::Acquire));
    assert!(matches!(receiver.try_recv(), Ok(Event::Input(_))));
}

#[test]
fn mouse_protocol_uses_exact_targets_and_rejects_invalid_commands() {
    let Event::Mouse(close) =
        Response::parse(r#"{"command":"close","generation":2,"pid":10,"window_id":42}"#).unwrap()
    else {
        panic!("Expected mouse response")
    };
    assert_eq!(close.command, MouseCommand::Close);
    assert_eq!(
        (close.generation, close.pid, close.window_id),
        (SessionGeneration::fixture(2), 10, Some(42))
    );
    let Event::Mouse(select) =
        Response::parse(r#"{"command":"select","generation":3,"pid":10}"#).unwrap()
    else {
        panic!("Expected mouse response")
    };
    assert_eq!(select.command, MouseCommand::Select);
    assert_eq!(select.window_id, None);
    for invalid in [
        r#"{"command":"close","generation":0,"pid":10}"#,
        r#"{"command":"close","generation":1,"pid":-1}"#,
        r#"{"command":"close","generation":1,"pid":10,"window_id":0}"#,
        r#"{"command":"forcequit","generation":1,"pid":10}"#,
        r#"{"command":"close","generation":1,"pid":10,"index":2}"#,
    ] {
        assert!(Response::parse(invalid).is_err());
    }
}

#[test]
fn layout_protocol_validates_generation_and_bounded_nonzero_columns() {
    let Event::Layout {
        generation,
        columns,
    } = Response::parse(r#"{"command":"layout","generation":3,"columns":7}"#).unwrap()
    else {
        panic!("Expected layout response")
    };
    assert_eq!(
        (generation, columns.get()),
        (SessionGeneration::fixture(3), 7)
    );
    for invalid in [
        r#"{"command":"layout","generation":0,"columns":7}"#,
        r#"{"command":"layout","generation":1,"columns":0}"#,
        r#"{"command":"layout","generation":1,"columns":-1}"#,
        r#"{"command":"layout","generation":1,"columns":257}"#,
        r#"{"command":"layout","generation":1}"#,
        r#"{"command":"layout","generation":1,"columns":7,"pid":1}"#,
    ] {
        assert!(Response::parse(invalid).is_err());
    }
}

#[test]
fn runtime_commands_and_responses_cross_the_swift_wire_boundary() -> Result<()> {
    let mut fixture = Fixture::new();
    let path = std::env::var_os("TINY_SWITCHER_TEST_OVERLAY").context("Run through CMake")?;
    fixture.spawn(
        Command::new(path).arg("--protocol-fixture"),
        Duration::from_secs(10),
        Duration::from_secs(3),
    )?;
    let ui = fixture.ui.as_mut().unwrap();
    let generation = SessionGeneration::fixture(42);
    let page_id = PageId::new(99);
    let entries = [Entry {
        pid: 7,
        window_id: Some(10),
        title: "Fixture\n日本語".into(),
        app_name: "Test".into(),
        minimized: false,
        closed: false,
        fullscreen: Some(true),
    }];
    let pages = [PageBinding {
        pid: 7,
        window_id: 10,
        page_id,
    }];
    let icons = [crate::favicons::Icon {
        pid: 7,
        window_id: 10,
        page_id,
        data: Some("AQID".into()),
        status: "Fixture".into(),
    }];
    for message in [
        Message::Prepare {
            generation,
            mode: Mode::AppWindows,
            selected: 0,
            entries: &entries,
        },
        Message::Show {
            generation,
            mode: Mode::AppWindows,
            selected: 0,
            entries: &entries,
            shortcut_ns: Some(123),
        },
        Message::Select {
            generation,
            selected: 0,
        },
        Message::Pages {
            generation,
            pages: &pages,
        },
        Message::Favicons {
            generation,
            icons: &icons,
        },
        Message::Faviconaccess { available: true },
        Message::Permissions {
            input_monitoring_required: false,
        },
        Message::Resetpreviews,
        Message::Notice { message: "notice" },
        Message::Error { message: "error" },
        Message::Hide,
    ] {
        enqueue(ui, encode(message)?)?;
    }
    let next = || {
        fixture
            .events
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
    };
    assert!(
        matches!(next()?, Event::Layout { generation: g, columns } if g == generation && columns.get() == 3)
    );
    for expected in [MouseCommand::Select, MouseCommand::Close] {
        assert!(
            matches!(next()?, Event::Mouse(MouseAction { command, generation: g, pid: 7, window_id: Some(10), .. }) if g == generation && command == expected)
        );
    }
    assert!(
        matches!(next()?, Event::RetryFavicons(g, page) if g == generation && Some(page) == page_id)
    );
    assert!(matches!(
        next()?,
        Event::RequestPermission(Permission::Accessibility)
    ));
    assert!(matches!(
        next()?,
        Event::RequestPermission(Permission::InputMonitoring)
    ));
    assert!(matches!(next()?, Event::RequestFaviconAccess));
    assert!(matches!(next()?, Event::UiClosed));
    Ok(())
}

#[test]
fn swift_helper_accepts_fragmented_unicode_and_exits_on_eof() -> Result<()> {
    let path = std::env::var_os("TINY_SWITCHER_TEST_UI")
        .context("Run tests through the CMake check target to build the Swift fixture")?;
    let mut fixture = Fixture::new();
    fixture.spawn(
        &mut Command::new(path),
        Duration::from_secs(10),
        Duration::from_secs(3),
    )?;
    let ui = fixture.ui.as_mut().unwrap();
    for input_monitoring_required in [false, true] {
        ui.send(Message::Permissions {
            input_monitoring_required,
        })?;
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
        generation: SessionGeneration::INITIAL,
        shortcut_ns: Some(123),
        mode: Mode::AllWindows,
        selected: 0,
        entries: &entries,
    })?;
    bytes.push(b'\n');
    for byte in bytes {
        enqueue(ui, vec![byte])?;
    }
    enqueue(ui, encode(Message::Hide)?)?;
    ui.shutdown()?;
    ensure!(
        ui.child
            .try_wait()?
            .context("UI fixture still running")?
            .success(),
        "UI fixture failed"
    );
    Ok(())
}

#[test]
fn overlay_delay_requires_held_command_and_preserves_the_latest_selection() -> Result<()> {
    let mut fixture = Fixture::new();
    fixture.start("fragmented", Duration::from_secs(3), Duration::from_secs(2))?;
    let ui = fixture.ui.as_mut().unwrap();
    let (outgoing, messages) = sync_channel(16);
    let original = ui.outgoing.replace(outgoing);
    let mut session = Session::new(
        Mode::AllWindows,
        (1..=2)
            .map(|id| Entry {
                pid: 42,
                window_id: Some(id),
                title: format!("Fixture {id}"),
                app_name: "Fixture".into(),
                minimized: false,
                closed: false,
                fullscreen: None,
            })
            .collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    let next = || {
        serde_json::from_slice::<serde_json::Value>(&messages.try_recv().unwrap().take().unwrap())
            .unwrap()
    };
    let start = Instant::now();
    assert!(ui.select(&session).is_err());
    assert!(ui.update_snapshot(&session).is_err());
    assert!(ui.start_replacement().is_err());
    ui.begin_session(&session, start)?;
    assert!(ui.begin_session(&session, start).is_err());
    let prepared = next();
    assert_eq!(prepared["command"], "prepare");
    session.step(CycleDirection::Forward);
    for _ in 0..101 {
        ui.select(&session)?;
        session.step(CycleDirection::Forward);
    }
    session.step(CycleDirection::Forward);
    ui.notice("barrier")?;
    ui.select(&session)?;
    let selection = next();
    assert_eq!(selection["command"], "select");
    assert_eq!(selection["selected"], 1);
    assert!(selection.get("entries").is_none());
    assert_eq!(next()["command"], "notice");
    assert_eq!(next()["command"], "select");
    assert!(messages.try_recv().is_err());
    let old_generation = ui.generation();
    session.mode = Mode::AppWindows;
    ui.start_replacement()?;
    ui.update_snapshot(&session)?;
    assert_eq!(next()["command"], "hide");
    assert!(ui.accepts(ui.generation()));
    assert!(!ui.accepts(old_generation));
    let prepared = next();
    assert_eq!(prepared["command"], "prepare");
    for milliseconds in [199, 200] {
        ui.reveal(&session, start + Duration::from_millis(milliseconds), true)?;
        assert!(messages.try_recv().is_err());
    }
    ui.reveal(&session, start + Duration::from_millis(201), false)?;
    assert!(messages.try_recv().is_err());
    ui.reveal(&session, start + Duration::from_millis(201), true)?;
    let shown = next();
    assert_eq!(shown["command"], "show");
    assert_eq!(shown["selected"], 1);
    assert_eq!(shown["generation"], prepared["generation"]);
    ui.reveal(&session, start + Duration::from_secs(1), true)?;
    assert!(messages.try_recv().is_err());
    session.step(CycleDirection::Forward);
    ui.update_snapshot(&session)?;
    assert_eq!(next()["command"], "show");
    session.mode = Mode::AllWindows;
    ui.start_replacement()?;
    ui.update_snapshot(&session)?;
    assert_eq!(next()["command"], "hide");
    assert_eq!(next()["command"], "show");
    ui.hide()?;
    assert_eq!(next()["command"], "hide");

    for cancel_with_error in [false, true] {
        let start = start + Duration::from_secs(2);
        ui.begin_session(&session, start)?;
        assert_eq!(next()["command"], "prepare");
        if cancel_with_error {
            ui.error("Fixture cancellation")?;
        } else {
            ui.hide()?;
        }
        assert_eq!(
            next()["command"],
            if cancel_with_error { "error" } else { "hide" }
        );
        ui.reveal(&session, start + Duration::from_secs(1), true)?;
        assert!(messages.try_recv().is_err());
    }
    ui.begin_session(&session, start + Duration::from_secs(4))?;
    assert_eq!(next()["command"], "prepare");
    session.navigate(crate::model::Direction::Down)?;
    assert!(session.defer_commit(crate::model::CommitIntent::Release));
    ui.reveal(&session, start + Duration::from_secs(5), true)?;
    assert!(messages.try_recv().is_err());
    ui.outgoing = original;
    Ok(())
}

#[test]
fn bounded_lines_preserve_fragmented_utf8_and_exact_limit() {
    let cancelled = AtomicBool::new(false);
    for capacity in [1, 8192] {
        let mut reader = BufReader::with_capacity(capacity, "日本語\nREADY\r\n".as_bytes());
        assert_eq!(
            read_line(&mut reader, &cancelled).unwrap().unwrap(),
            "日本語"
        );
        assert_eq!(
            read_line(&mut reader, &cancelled).unwrap().unwrap(),
            "READY"
        );
        assert!(read_line(&mut reader, &cancelled).unwrap().is_none());
    }
    let mut bytes = vec![b'x'; MAX_MESSAGE_BYTES];
    bytes.push(b'\n');
    assert_eq!(
        read_line(&mut BufReader::new(bytes.as_slice()), &cancelled)
            .unwrap()
            .unwrap()
            .len(),
        MAX_MESSAGE_BYTES
    );
}

#[test]
fn inline_favicons_split_into_bounded_frames_without_losing_targets() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let data = STANDARD.encode(vec![0xab; 256 * 1024]);
    let mut batch = favicon_batch(7, 5);
    for icon in &mut batch.icons {
        icon.data = Some(data.clone());
    }
    let queue = FaviconQueue::default();
    queue.replace(Some(batch)).unwrap();
    let (_sender, messages) = sync_channel(16);
    let mut ids = Vec::new();
    while let Some(frame) = queue.next_frame(&messages).unwrap() {
        assert!(frame.len() <= MAX_MESSAGE_BYTES + 1);
        assert_eq!(frame.last(), Some(&b'\n'));
        let json: serde_json::Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(json["generation"], 7);
        for icon in json["icons"].as_array().unwrap() {
            assert_eq!(icon["data"], data);
            ids.push(icon["window_id"].as_u64().unwrap());
        }
    }
    assert_eq!(ids, [1, 2, 3, 4, 5]);
    let mut oversized = favicon_batch(7, 1);
    oversized.icons[0].status = "x".repeat(MAX_MESSAGE_BYTES);
    queue.replace(Some(oversized)).unwrap();
    assert!(write_messages(&mut Vec::new(), messages, &queue, &AtomicBool::new(false)).is_err());
}

fn favicon_batch(generation: u64, count: u32) -> FaviconBatch {
    FaviconBatch {
        generation: SessionGeneration::fixture(generation),
        icons: (1..=count)
            .map(|id| crate::favicons::Icon {
                pid: 42,
                window_id: id,
                page_id: PageId::new(u64::from(id)),
                data: Some("AQID".into()),
                status: "Firefox page favicon".into(),
            })
            .collect(),
    }
}

#[test]
fn favicon_retry_protocol_requires_a_valid_generation() {
    assert!(matches!(
        Response::parse(r#"{"command":"retryfavicons","generation":7,"page_id":9}"#).unwrap(),
        Event::RetryFavicons(generation, page)
            if generation == SessionGeneration::fixture(7) && Some(page) == PageId::new(9)
    ));
    for invalid in [
        r#"{"command":"retryfavicons"}"#,
        r#"{"command":"retryfavicons","generation":0,"page_id":1}"#,
        r#"{"command":"retryfavicons","generation":1,"page_id":0}"#,
        r#"{"command":"retryfavicons","generation":7,"pid":1}"#,
    ] {
        assert!(Response::parse(invalid).is_err());
    }
}

#[test]
fn page_bindings_precede_icons_published_after_an_empty_control_poll() {
    let queue = FaviconQueue::default();
    let (sender, messages) = sync_channel(2);
    assert!(queue.next_frame(&messages).unwrap().is_none());
    let batch = favicon_batch(7, 1);
    let icon = &batch.icons[0];
    let pages = encode(Message::Pages {
        generation: batch.generation,
        pages: &[PageBinding {
            pid: icon.pid,
            window_id: icon.window_id,
            page_id: icon.page_id,
        }],
    })
    .unwrap();
    sender.try_send(Frame::Control(pages.clone())).unwrap();
    queue.replace(Some(batch)).unwrap();
    assert_eq!(queue.next_frame(&messages).unwrap().unwrap(), pages);
    let frame = queue.next_frame(&messages).unwrap().unwrap();
    let result: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(result["command"], "favicons");
    assert_eq!(result["icons"][0]["page_id"], 1);
    assert!(queue.next_frame(&messages).unwrap().is_none());
}

#[test]
fn favicon_updates_replace_unwritten_batches_and_can_be_retired() {
    let queue = FaviconQueue::default();
    let (_sender, messages) = sync_channel(1);
    queue.replace(Some(favicon_batch(1, 3))).unwrap();
    assert!(queue.next_frame(&messages).unwrap().is_some());
    queue.replace(Some(favicon_batch(2, 1))).unwrap();
    let frame = queue.next_frame(&messages).unwrap().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(json["generation"], 2);
    assert_eq!(json["icons"][0]["window_id"], 1);
    assert!(queue.next_frame(&messages).unwrap().is_none());
    queue.replace(Some(favicon_batch(2, 3))).unwrap();
    queue.replace(None).unwrap();
    assert!(queue.next_frame(&messages).unwrap().is_none());
}

#[test]
fn blocked_favicons_leave_control_capacity_and_yield_between_frames() {
    struct PausedWriter {
        output: SyncSender<Vec<u8>>,
        advance: Receiver<()>,
    }
    impl Write for PausedWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.output
                .send(bytes.to_vec())
                .map_err(std::io::Error::other)?;
            self.advance
                .recv_timeout(Duration::from_secs(3))
                .map_err(std::io::Error::other)?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let queue = Arc::new(FaviconQueue::default());
    queue.replace(Some(favicon_batch(1, 32))).unwrap();
    let (sender, messages) = sync_channel(16);
    let (output, observed) = sync_channel(1);
    let (advance, resume) = sync_channel(1);
    let worker_queue = Arc::clone(&queue);
    let worker = std::thread::spawn(move || {
        write_messages(
            &mut PausedWriter {
                output,
                advance: resume,
            },
            messages,
            &worker_queue,
            &AtomicBool::new(false),
        )
    });
    let first = observed.recv_timeout(Duration::from_secs(3)).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(json["command"], "favicons");
    for _ in 0..32 {
        queue.replace(Some(favicon_batch(1, 32))).unwrap();
    }
    let controls: Vec<_> = (0..16)
        .map(|index| {
            encode(if index == 0 {
                Message::Hide
            } else {
                Message::Notice {
                    message: "Fixture control",
                }
            })
            .unwrap()
        })
        .collect();
    for bytes in &controls {
        sender.try_send(Frame::Control(bytes.clone())).unwrap();
    }
    advance.send(()).unwrap();
    for expected in controls {
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(3)).unwrap(),
            expected
        );
        // Retire the rest only after proving that control traffic overtook it.
        queue.replace(None).unwrap();
        advance.send(()).unwrap();
    }
    drop(sender);
    worker.join().unwrap().unwrap();
    assert!(observed.try_recv().is_err());
}

#[test]
fn swift_helper_rejects_malformed_oversized_and_truncated_input() -> Result<()> {
    for bytes in [
        b"not JSON\n".to_vec(),
        vec![0xff, b'\n'],
        vec![b'x'; MAX_MESSAGE_BYTES + 1],
        b"{\"command\":\"hide\"}".to_vec(),
    ] {
        let path = std::env::var_os("TINY_SWITCHER_TEST_UI")
            .context("Run through the CMake check target")?;
        let mut fixture = Fixture::new();
        fixture.spawn(
            &mut Command::new(path),
            Duration::from_secs(10),
            Duration::from_secs(3),
        )?;
        let ui = fixture.ui.as_mut().unwrap();
        enqueue(ui, bytes)?;
        ui.shutdown()?;
        assert_eq!(ui.child.try_wait()?.unwrap().code(), Some(1));
        assert!(ui.writer.is_none() && ui.reader.is_none());
    }
    Ok(())
}

#[test]
fn bounded_lines_reject_oversized_invalid_utf8_and_truncated_frames() {
    for (bytes, expected) in [
        (vec![b'x'; MAX_MESSAGE_BYTES + 1], "exceeds 1 MiB"),
        (vec![0xff, b'\n'], "not valid UTF-8"),
        (b"READY".to_vec(), "Truncated"),
    ] {
        let error = read_line(
            &mut BufReader::new(bytes.as_slice()),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

#[test]
fn ui_startup_rejects_missing_readiness_partial_and_invalid_messages() {
    for (mode, expected) in [
        ("no-ready", "did not report ready"),
        ("partial", "did not report ready"),
        ("truncated", "Truncated UI message"),
        ("malformed", "Invalid UI response"),
        ("invalid-utf8", "not valid UTF-8"),
        ("oversized", "exceeds 1 MiB"),
        ("early-exit", "did not report ready"),
    ] {
        let mut fixture = Fixture::new();
        let start = Instant::now();
        let timeout = if mode == "oversized" {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(300)
        };
        let error = fixture
            .start(mode, timeout, Duration::from_secs(2))
            .unwrap_err();
        assert!(format!("{error:#}").contains(expected), "{mode}: {error:#}");
        assert!(start.elapsed() < Duration::from_secs(6));
        if !matches!(mode, "early-exit" | "truncated") {
            assert!(fixture.directory.join("eof").exists(), "{mode}");
        }
    }
}

#[test]
fn fragmented_ui_readiness_and_eof_join_both_transport_threads() {
    let mut fixture = Fixture::new();
    fixture
        .start("fragmented", Duration::from_secs(3), Duration::from_secs(2))
        .unwrap();
    let ui = fixture.ui.as_mut().unwrap();
    ui.shutdown().unwrap();
    assert!(ui.writer.is_none() && ui.reader.is_none());
    assert!(ui.child.try_wait().unwrap().unwrap().success());
    assert!(fixture.directory.join("eof").exists());
}

#[test]
fn unexpected_ui_exit_reports_closure_and_status() {
    let mut fixture = Fixture::new();
    fixture
        .start(
            "exit-after-release",
            Duration::from_secs(3),
            Duration::from_secs(2),
        )
        .unwrap();
    fixture.release();
    assert!(matches!(
        fixture
            .events
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))
            .unwrap(),
        Event::UiClosed
    ));
    let ui = fixture.ui.as_mut().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while ui.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(POLL_INTERVAL);
    }
    assert_eq!(ui.child.try_wait().unwrap().unwrap().code(), Some(23));
    assert!(
        ui.send(Message::Hide)
            .unwrap_err()
            .to_string()
            .contains("UI exited")
    );
    ui.shutdown().unwrap();
    assert!(ui.writer.is_none() && ui.reader.is_none());
}

#[test]
fn blocked_ui_pipes_and_unresponsive_shutdown_cancel_and_join_without_killing() {
    for mode in ["blocked-pipes", "hold-after-eof"] {
        let mut fixture = Fixture::new();
        fixture
            .start(mode, Duration::from_secs(3), Duration::from_millis(150))
            .unwrap();
        let ui = fixture.ui.as_mut().unwrap();
        if mode == "blocked-pipes" {
            let text = "x".repeat(MAX_MESSAGE_BYTES / 2);
            let mut full = false;
            for _ in 0..32 {
                if let Err(error) = ui.send(Message::Notice { message: &text }) {
                    assert!(error.to_string().contains("queue is full"));
                    full = true;
                    break;
                }
            }
            assert!(full, "Blocked UI failed to backpressure outgoing messages");
        }
        let start = Instant::now();
        let error = ui.shutdown().unwrap_err().to_string();
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(error.contains("no force-kill attempted"), "{error}");
        assert!(error.contains(&format!("PID {}", ui.child.id())));
        assert!(ui.child.try_wait().unwrap().is_none());
        assert!(ui.writer.is_none() && ui.reader.is_none());
        if mode == "hold-after-eof" {
            assert!(fixture.directory.join("eof").exists());
        }
        fixture.release();
        let ui = fixture.ui.as_mut().unwrap();
        ui.shutdown_timeout = Duration::from_secs(3);
        ui.shutdown().unwrap();
        assert!(ui.child.try_wait().unwrap().unwrap().success());
    }
}

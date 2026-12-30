use super::*;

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
    fixture.directory.release();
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
    assert!(ui.shutdown().unwrap_err().to_string().contains("23"));
    assert!(ui.writer.is_none() && ui.reader.is_none());
}

#[test]
fn shutdown_preserves_both_transport_failures() {
    let error = join_transport([
        std::thread::spawn(|| Err(anyhow::anyhow!("broken pipe").context("writer"))),
        std::thread::spawn(|| Err(anyhow::anyhow!("bad frame").context("reader"))),
    ])
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("writer: broken pipe") && error.contains("reader: bad frame"),
        "{error}"
    );
}

#[test]
fn protocol_failure_and_child_exit_are_both_reported() -> Result<()> {
    let mut fixture = Fixture::new();
    fixture.start(
        "bad-response-and-exit",
        Duration::from_secs(3),
        Duration::from_secs(2),
    )?;
    assert!(matches!(
        fixture
            .events
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(3))?,
        Event::UiClosed
    ));
    let ui = fixture.ui.as_mut().unwrap();
    let diagnostic = format!("{:#}", ui.shutdown().unwrap_err());
    assert!(
        diagnostic.contains("23") && diagnostic.contains("Invalid UI response"),
        "{diagnostic}"
    );
    assert!(ui.writer.is_none() && ui.reader.is_none());
    Ok(())
}

#[test]
fn only_explicit_quit_is_a_successful_unsolicited_shutdown() -> Result<()> {
    for (mode, expected) in [
        ("quit", None),
        ("clean-eof", Some("unexpected EOF")),
        ("bad-response", Some("Invalid UI response")),
        ("duplicate-ready", Some("Duplicate UI readiness")),
    ] {
        let mut fixture = Fixture::new();
        fixture.start(mode, Duration::from_secs(3), Duration::from_secs(2))?;
        assert!(matches!(
            fixture
                .events
                .as_ref()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))?,
            Event::UiClosed
        ));
        let ui = fixture.ui.as_mut().unwrap();
        assert!(ui.closed());
        let result = ui.shutdown();
        if let Some(expected) = expected {
            let error = result.unwrap_err();
            assert!(error.to_string().contains(expected), "{mode}: {error:#}");
        } else {
            result?;
        }
        assert!(ui.writer.is_none() && ui.reader.is_none());
    }
    Ok(())
}

#[test]
fn blocked_ui_pipes_and_unresponsive_shutdown_cancel_and_join_without_killing() {
    for mode in ["blocked-pipes", "hold-after-eof"] {
        let mut fixture = Fixture::new();
        let path = fixture.directory.join("instance.lock");
        let lock = std::fs::File::create(&path).unwrap();
        lock.try_lock().unwrap();
        let contender = std::fs::File::open(path).unwrap();
        let mut command = Command::new(std::env::var_os("TINY_SWITCHER_TEST_UI_FIXTURE").unwrap());
        command.arg(mode).arg(&*fixture.directory);
        super::super::transport::inherit_instance_lock(&mut command, &lock).unwrap();
        fixture
            .spawn(
                &mut command,
                Duration::from_secs(3),
                Duration::from_millis(150),
            )
            .unwrap();
        drop(command);
        drop(lock);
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
        assert!(matches!(
            contender.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        assert!(ui.writer.is_none() && ui.reader.is_none());
        if mode == "hold-after-eof" {
            assert!(fixture.directory.join("eof").exists());
        }
        fixture.directory.release();
        let ui = fixture.ui.as_mut().unwrap();
        ui.shutdown_timeout = Duration::from_secs(3);
        ui.shutdown().unwrap();
        assert!(ui.child.try_wait().unwrap().unwrap().success());
        contender.try_lock().unwrap();
    }
}

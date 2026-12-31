use super::*;

#[test]
fn oversized_snapshot_preserves_selection_and_targets_with_escaped_unicode() -> Result<()> {
    let entries = (1..=8)
        .map(|id| Entry {
            pid: 7,
            window_id: Some(id),
            title: "日本語\u{1}".repeat(16_384),
            app_name: "Test".into(),
            minimized: false,
            closed: false,
            fullscreen: None,
        })
        .collect::<Vec<_>>();
    let generation = SessionGeneration::INITIAL;
    let mode = Mode::AllWindows;
    for message in [
        Message::Prepare {
            generation,
            mode,
            selected: 6,
            entries: &entries,
        },
        Message::Show {
            generation,
            mode,
            selected: 6,
            highlight_revision: None,
            entries: &entries,
            shortcut_ns: None,
        },
    ] {
        let bytes = encode(message)?;
        assert!(bytes.len() <= MAX_MESSAGE_BYTES + 1);
        let decoded: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(decoded["selected"], 6);
        let rows = decoded["entries"].as_array().unwrap();
        assert_eq!(rows.len(), entries.len());
        for (row, original) in rows.iter().zip(&entries) {
            assert_eq!(row["window_id"], original.window_id.unwrap());
            assert_eq!(row["app_name"], "Test");
            let title = row["title"].as_str().unwrap();
            assert!(
                original
                    .title
                    .starts_with(title.strip_suffix("...").unwrap())
            );
        }
    }
    Ok(())
}

#[test]
fn mouse_protocol_uses_exact_targets_and_rejects_invalid_commands() {
    let Response::Event(Event::Mouse(close)) =
        Response::parse(r#"{"command":"close","generation":2,"pid":10,"window_id":42}"#).unwrap()
    else {
        panic!("Expected mouse response")
    };
    assert_eq!(close.command, MouseCommand::Close);
    assert_eq!(
        (close.generation, close.pid, close.window_id),
        (SessionGeneration::fixture(2), 10, Some(42))
    );
    let Response::Event(Event::Mouse(select)) =
        Response::parse(r#"{"command":"select","generation":3,"pid":10}"#).unwrap()
    else {
        panic!("Expected mouse response")
    };
    assert_eq!(select.command, MouseCommand::Select);
    assert_eq!(select.window_id, None);
    let Response::Event(Event::Mouse(quit)) =
        Response::parse(r#"{"command":"quit","generation":3,"pid":10}"#).unwrap()
    else {
        panic!("Expected app quit action")
    };
    assert_eq!(
        (quit.command, quit.pid, quit.window_id),
        (MouseCommand::Quit, 10, None)
    );
    for invalid in [
        r#"{"command":"quit","generation":1,"pid":10,"window_id":42}"#,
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
    let Response::Event(Event::Layout {
        generation,
        columns,
        ..
    }) =
        Response::parse(r#"{"command":"layout","generation":3,"columns":7,"frame":[0,0,800,600]}"#)
            .unwrap()
    else {
        panic!("Expected layout response")
    };
    assert_eq!(
        (generation, columns.get()),
        (SessionGeneration::fixture(3), 7)
    );
    for invalid in [
        r#"{"command":"layout","generation":0,"columns":7,"frame":[0,0,800,600]}"#,
        r#"{"command":"layout","generation":1,"columns":0,"frame":[0,0,800,600]}"#,
        r#"{"command":"layout","generation":1,"columns":-1,"frame":[0,0,800,600]}"#,
        r#"{"command":"layout","generation":1,"columns":257,"frame":[0,0,800,600]}"#,
        r#"{"command":"layout","generation":1,"frame":[0,0,800,600]}"#,
        r#"{"command":"layout","generation":1,"columns":7,"pid":1,"frame":[0,0,800,600]}"#,
        r#"{"command":"layout","generation":1,"columns":7,"frame":[0,0,0,600]}"#,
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
        title: "Fixture\n\u{200b}日本語".into(),
        app_name: "Test".into(),
        minimized: false,
        closed: false,
        fullscreen: Some(true),
    }];
    let entry = &entries[0];
    assert!(!crate::native::blank_label(&entry.title));
    let invisible = Entry {
        title: " \u{200b}\u{a0}".into(),
        ..entry.clone()
    };
    assert!(crate::native::blank_label(&invisible.title));
    let missing_app = Entry {
        pid: -1,
        window_id: None,
        fullscreen: None,
        ..entry.clone()
    };
    let zero_window = Entry {
        window_id: Some(0),
        ..entry.clone()
    };
    for message in [
        Message::Prepare {
            generation,
            mode: Mode::AllWindows,
            selected: 0,
            entries: std::slice::from_ref(&invisible),
        },
        Message::Prepare {
            generation,
            mode: Mode::AllWindows,
            selected: 0,
            entries: std::slice::from_ref(&missing_app),
        },
        Message::Show {
            generation,
            mode: Mode::AllWindows,
            selected: 0,
            entries: std::slice::from_ref(&zero_window),
            highlight_revision: None,
            shortcut_ns: None,
        },
        Message::Show {
            generation,
            mode: Mode::AppWindows,
            selected: entries.len(),
            highlight_revision: None,
            entries: &entries,
            shortcut_ns: None,
        },
    ] {
        enqueue(ui, encode(message)?)?;
    }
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
            highlight_revision: Some(77),
            shortcut_ns: Some(123),
        },
        Message::Select {
            generation,
            selected: 0,
        },
        Message::CheckClick {
            generation,
            mouse_down_ns: 456,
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
            accessibility: true,
            listen_access: false,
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
        matches!(next()?, Event::Layout { generation: g, columns, frame, presented_ns: Some(123), checked_mouse_down_ns: Some(456) } if g == generation && columns.get() == 3 && frame == [-500.,0.,0.,300.])
    );
    for expected in [MouseCommand::Select, MouseCommand::Close] {
        assert!(
            matches!(next()?, Event::Mouse(MouseAction { command, generation: g, pid: 7, window_id: Some(10), mouse_down_ns: Some(123456789), event_number: 37, .. }) if g == generation && command == expected)
        );
    }
    assert!(matches!(next()?, Event::MouseDispatched(g, 123456789, 37) if g == generation));
    assert!(matches!(next()?, Event::Highlighted(g, 77, 900) if g == generation));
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
    assert!(matches!(next()?, Event::ResetPermissions));
    assert!(matches!(next()?, Event::UiClosed));
    fixture.ui.as_mut().unwrap().shutdown()?;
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
            accessibility: true,
            listen_access: false,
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
        highlight_revision: None,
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
        assert!(ui.shutdown().is_err());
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

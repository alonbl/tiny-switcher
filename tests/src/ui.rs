use super::*;

#[test]
fn mouse_protocol_uses_exact_targets_and_rejects_invalid_commands() {
    let close = MouseAction::parse(r#"{"command":"close","generation":2,"pid":10,"window_id":42}"#)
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

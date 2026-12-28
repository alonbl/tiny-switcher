use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

use super::*;

struct Fixture {
    directory: PathBuf,
    guard: Option<Guard>,
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let directory = PathBuf::from(
            std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY")
                .expect("Run through the CMake check target"),
        )
        .join(format!(
            "guard-fixture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&directory).unwrap();
        Self {
            directory,
            guard: None,
        }
    }

    fn start(&mut self, mode: &str, startup: Duration, shutdown: Duration) -> Result<()> {
        let executable = std::env::var_os("TINY_SWITCHER_TEST_GUARD")
            .context("Run through the CMake check target")?;
        self.guard = Some(Guard::spawn(
            Command::new(executable).arg(mode).arg(&self.directory),
            startup,
            shutdown,
        )?);
        Ok(())
    }

    fn release(&self) {
        std::fs::write(self.directory.join("release"), b"release").unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.release();
        if let Some(mut guard) = self.guard.take() {
            guard.shutdown_timeout = Duration::from_secs(3);
            if let Err(error) = guard.shutdown() {
                eprintln!("guard fixture cleanup: {error:#}");
            }
        }
        std::fs::remove_dir_all(&self.directory).unwrap();
    }
}

#[test]
fn missing_guard_is_reported_without_starting_a_child() {
    let fixture = Fixture::new();
    let result = Guard::spawn(
        &mut Command::new(fixture.directory.join("missing")),
        Duration::from_secs(3),
        Duration::from_secs(3),
    );
    let error = result.err().expect("Missing helper accepted");
    assert!(
        error
            .to_string()
            .contains("Cannot start native shortcut restoration helper")
    );
}

#[test]
fn startup_rejects_malformed_oversized_and_early_exit_helpers() {
    for (mode, expected) in [
        ("malformed", "Invalid shortcut guard readiness message"),
        ("oversized", "readiness exceeds 1 KiB"),
        ("early-exit", "before a complete readiness message"),
    ] {
        let mut fixture = Fixture::new();
        let error = fixture
            .start(mode, Duration::from_secs(3), Duration::from_secs(3))
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains(expected)
                || (mode == "early-exit" && message.contains("exited unexpectedly")),
            "{message}"
        );
        if mode != "early-exit" {
            assert!(fixture.directory.join("eof").exists());
        }
    }
}

#[test]
fn silent_and_unterminated_readiness_time_out_and_close_the_parent_pipe() {
    for mode in ["no-ready", "partial"] {
        let mut fixture = Fixture::new();
        let start = Instant::now();
        let error = fixture
            .start(mode, Duration::from_millis(150), Duration::from_secs(3))
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Timed out waiting"),
            "{error:#}"
        );
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(fixture.directory.join("eof").exists());
    }
}

#[test]
fn fragmented_readiness_and_parent_pipe_closure_complete_normally() {
    let mut fixture = Fixture::new();
    fixture
        .start("fragmented", Duration::from_secs(3), Duration::from_secs(3))
        .unwrap();
    let guard = fixture.guard.as_mut().unwrap();
    guard.check_running().unwrap();
    guard.shutdown().unwrap();
    assert!(guard.child.try_wait().unwrap().unwrap().success());
    assert!(fixture.directory.join("eof").exists());
}

#[test]
fn shutdown_timeout_preserves_the_child_for_restoration_and_later_join() {
    let mut fixture = Fixture::new();
    fixture
        .start(
            "hold-after-eof",
            Duration::from_secs(3),
            Duration::from_millis(150),
        )
        .unwrap();
    let guard = fixture.guard.as_mut().unwrap();
    let pid = guard.child.id();
    let start = Instant::now();
    let error = guard.shutdown().unwrap_err().to_string();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(error.contains(&format!("PID {pid}")));
    assert!(error.contains("no force-kill attempted"));
    assert!(guard.child.try_wait().unwrap().is_none());
    assert!(fixture.directory.join("eof").exists());
    fixture.release();
    let guard = fixture.guard.as_mut().unwrap();
    guard.shutdown_timeout = Duration::from_secs(3);
    guard.shutdown().unwrap();
}

#[test]
fn restoration_failure_is_reported_after_an_orderly_shutdown() {
    let mut fixture = Fixture::new();
    fixture
        .start(
            "restore-fails",
            Duration::from_secs(3),
            Duration::from_secs(3),
        )
        .unwrap();
    let mut hotkeys = crate::hotkeys::Hotkeys::without_registrations(fixture.guard.take().unwrap());
    let error = hotkeys.shutdown().unwrap_err();
    assert!(fixture.directory.join("eof").exists());
    assert!(error.to_string().contains("24"), "{error:#}");
    hotkeys.shutdown().unwrap();
}

#[test]
fn unexpected_exit_after_readiness_is_reported_with_status() {
    let mut fixture = Fixture::new();
    fixture
        .start(
            "exit-after-release",
            Duration::from_secs(3),
            Duration::from_secs(3),
        )
        .unwrap();
    fixture.release();
    let guard = fixture.guard.as_mut().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let error = loop {
        if let Err(error) = guard.check_running() {
            break error;
        }
        assert!(Instant::now() < deadline, "Fixture did not exit");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(error.to_string().contains("exited unexpectedly"));
    assert_eq!(guard.child.try_wait().unwrap().unwrap().code(), Some(23));
}

use super::*;

#[test]
fn captures_both_pipes_without_deadlocking_and_reports_failure() {
    let output = checked_with(
        Command::new("/bin/sh").args([
            "-c",
            "i=0; while [ \"$i\" -lt 20000 ]; do printf stdout; printf stderr >&2; i=$((i + 1)); done",
        ]),
        Duration::from_secs(10),
        || false,
    )
    .unwrap();
    assert_eq!(output.stdout, b"stdout".repeat(20000));
    assert_eq!(output.stderr, b"stderr".repeat(20000));
    let error = checked_command(
        Command::new("/bin/sh").args(["-c", "printf 'fixture refused' >&2; exit 7"]),
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("fixture refused"));
    assert!(error.contains('7'));
}

#[test]
fn deadlines_and_cancellation_stop_and_reap_owned_children() {
    for cancel in [false, true] {
        let started = Instant::now();
        let error = checked_with(
            Command::new("/bin/sleep").arg("60"),
            Duration::from_millis(50),
            || cancel && started.elapsed() >= Duration::from_millis(20),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains(if cancel { "interrupted" } else { "timed out" }));
        assert!(started.elapsed() < Duration::from_secs(3));
        ensure_children_stopped().unwrap();
    }
    let mut child = Command::new("/bin/sleep").arg("60").spawn().unwrap();
    let pid = child.id();
    stop_child(&mut child).unwrap();
    assert!(child.try_wait().unwrap().is_some());
    assert_eq!(
        unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) },
        -1
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );
}

#[test]
fn output_overflow_is_an_explicit_error() {
    let error = checked_with(
        Command::new("/usr/bin/yes").arg("fixture"),
        Duration::from_secs(5),
        || false,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("output exceeds"));
    ensure_children_stopped().unwrap();
}

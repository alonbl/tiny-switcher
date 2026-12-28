use super::*;

#[test]
fn candidates_keep_unresolved_apps_only_in_all_windows() {
    let mut tracker = native::Tracker::default();
    tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let other = pid + 1;
    tracker.fixture_windowless(other, Some(30));
    tracker.apps.get_mut(&other).unwrap().info.hidden = true;
    let all = candidates::collect(&tracker, Mode::AllWindows, Some(pid));
    assert_eq!(all.len(), 3);
    let placeholder = all.iter().find(|entry| entry.pid == other).unwrap();
    assert_eq!(placeholder.title, "Fixture (hidden)");
    assert!(placeholder.window_id.is_none() && !placeholder.closed);
    assert!(candidates::collect(&tracker, Mode::AppWindows, Some(other)).is_empty());
    let scoped = candidates::collect(&tracker, Mode::AppWindows, Some(pid));
    assert_eq!(scoped.len(), 2);
    assert!(
        scoped
            .iter()
            .all(|entry| entry.pid == pid && entry.window_id.is_some())
    );
    tracker.fixture_inventory(other, None);
    assert!(
        candidates::collect(&tracker, Mode::AllWindows, None)
            .iter()
            .any(|entry| entry.pid == other && entry.closed)
    );
}

fn cycle(mode: Mode) -> Input {
    Input::new(Action::Cycle(mode, CycleDirection::Forward)).unwrap()
}

#[test]
fn interrupted_startup_retires_newer_presses_before_a_trailing_repeat() {
    let mut switching = Switching::new();
    let first = cycle(Mode::AllWindows);
    let second = cycle(Mode::AppWindows);
    switching.wait_for_startup(7, first);
    for input in [second, first] {
        assert!(!switching.admit(input).unwrap());
    }
    assert_eq!(switching.pending_actions.len(), 3);
    switching.cancel(false);
    assert!(second.is_cancelled());
    assert!(switching.next_action().is_none());
    assert!(!switching.active());
}

#[test]
fn cancellation_followed_by_a_new_press_has_an_independent_deadline_and_release() {
    let mut switching = Switching::new();
    let first = cycle(Mode::AppWindows);
    switching.wait_for_startup(7, first);
    assert!(
        !switching
            .admit(Input::new(Action::Commit).unwrap())
            .unwrap()
    );
    assert!(
        switching
            .admit(Input::new(Action::Cancel).unwrap())
            .unwrap()
    );
    switching.cancel(false);
    let mut next = cycle(Mode::AllWindows);
    next.pressed_at = first.pressed_at + STARTUP_TIMEOUT;
    switching.wait_for_startup(8, next);
    let release = Input::new(Action::Commit).unwrap();
    assert!(!switching.admit(release).unwrap());
    assert!(switching.timeout(next.pressed_at).is_none());
    assert!(switching.next_action().is_none());
    assert_eq!(switching.pending_actions.len(), 2);
    assert_eq!(switching.pending_actions[0].sequence, next.sequence);
    assert_eq!(switching.pending_actions[1].sequence, release.sequence);
    assert!(
        switching
            .timeout(next.pressed_at + STARTUP_TIMEOUT)
            .is_some()
    );
}

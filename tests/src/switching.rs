use super::*;

#[test]
fn non_key_dialog_round_trip_does_not_record_unobserved_focus() {
    let (_directory, _events, mut app) = super::super::tests::make_fixture(true);
    let main = app.history.transition.target().unwrap();
    let dialog = WindowKey { id: 20, ..main };
    let other = WindowKey {
        pid: main.pid + 1,
        id: 30,
    };
    app.tracker.fixture_close_source(other);
    app.history.transition.cancel();
    app.history.observe(other.pid, Some(other.id));
    app.history
        .transition
        .begin(dialog, SessionGeneration::INITIAL, Instant::now());
    app.observe_navigation_pair(other.pid, Some(other.id));
    app.observe_navigation_pair(main.pid, None);
    app.observe_navigation_pair(main.pid, Some(dialog.id));
    assert!(app.switching.navigation_pair.is_none());
    app.observe_navigation_pair(main.pid, Some(main.id));
    app.history.settle_focus(Some((main.pid, Some(main.id))));
    for (cursor, expected) in [(dialog, main), (main, dialog)] {
        let mut entries = candidates::collect(&app.tracker, Mode::AllWindows, Some(main.pid));
        app.history.order(&mut entries, app.history.current_focus());
        assert_eq!(entries[1].pid, other.pid);
        let current = app
            .switching
            .navigation_cursor(&mut entries, Some(main.pid), |_, _| Ok(true))
            .unwrap();
        assert_eq!(current, Some(cursor.id));
        let session = Session::new(
            Mode::AllWindows,
            entries,
            CycleDirection::Forward,
            CurrentEntry::Present,
        )
        .unwrap();
        assert_eq!(
            session.commit_target().unwrap().window_id,
            Some(expected.id)
        );
        app.switching.raised(expected);
        assert_eq!(app.history.current_window(main.pid), Some(main.id));
        assert_eq!(app.history.window_rank(main.pid, dialog.id), 0);
    }
    assert_eq!(
        app.switching
            .navigation_cursor(&mut [], Some(main.pid), |_, _| Ok(false))
            .unwrap(),
        None
    );
    assert!(app.switching.navigation_pair.is_none());
    app.history
        .transition
        .begin(dialog, SessionGeneration::INITIAL, Instant::now());
    app.observe_navigation_pair(main.pid, Some(main.id));
    app.user_interaction(|| Ok(Some(main.pid))).unwrap();
    assert!(app.switching.navigation_pair.is_none());
}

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

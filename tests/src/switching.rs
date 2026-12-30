use super::*;

impl Switching {
    pub(crate) fn left_down(
        &mut self,
        sequence: crate::model::InputSequence,
        timestamp: u64,
        now: Instant,
    ) -> Result<()> {
        self.pointer_down(sequence, timestamp, 0, now, None)
    }
}

#[test]
fn retimed_receipts_cannot_consume_a_different_press() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    let now = Instant::now();
    let switching = &mut app.switching;
    switching
        .pointer_down(input::next_sequence().unwrap(), 100_000_000, 37, now, None)
        .unwrap();
    switching.mouse_dispatched(120_000_000, 37);
    assert!(switching.clicks.is_empty());
    switching
        .left_down(input::next_sequence().unwrap(), 108_000_000, now)
        .unwrap();
    switching.mouse_dispatched(107_000_000, 37);
    switching.mouse_dispatched(101_000_000, 0);
    switching.mouse_dispatched(150_000_000, 0);
    assert_eq!(switching.clicks.len(), 1);
    switching.mouse_dispatched(108_000_500, 0);
    assert!(switching.clicks.is_empty());
}

#[test]
fn outside_clicks_age_out_without_keyboard_input() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    let now = Instant::now();
    for index in 0..=MAX_DEFERRED_INPUTS as u64 {
        app.switching
            .left_down(
                input::next_sequence().unwrap(),
                index,
                now + Duration::from_millis(index * 100),
            )
            .unwrap();
    }
    assert!(app.switching.retired_click.is_some());
    assert!(app.switching.session().is_some());
}

#[test]
fn a_single_snapshot_expires_closes_before_selecting_a_survivor() {
    let (_directory, _events, mut app) = super::super::tests::make_fixture(true);
    let pid = std::process::id() as i32;
    let mut entries = candidates::collect(&app.tracker, Mode::AllWindows, Some(pid));
    let expected = entries[1].window_id;
    let mut removed = entries[0].clone();
    removed.window_id = Some(30);
    entries.insert(0, removed);
    let now = Instant::now();
    let mut session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.watch_close(1, now);
    session.watch_close(0, now + Duration::from_secs(1));
    app.ui.begin_session(&session, now).unwrap();
    app.switching.set_session(Some(session));
    app.switching.overlay_revision = u64::MAX;
    app.refresh_snapshot(now + Duration::from_secs(2)).unwrap();
    assert_eq!(
        app.switching
            .session()
            .unwrap()
            .commit_target()
            .unwrap()
            .window_id,
        expected
    );
}

#[test]
fn confirmed_target_retires_a_transient_sibling_before_the_next_switch() {
    let (_directory, _events, mut app) = super::super::tests::make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let other = WindowKey {
        pid: target.pid + 1,
        id: 30,
    };
    app.tracker.fixture_close_source(other);
    app.history.transition.cancel();
    app.history.observe(other.pid, Some(other.id));
    let now = Instant::now();
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, now);
    app.observe_navigation_pair(target.pid, Some(20));
    app.check_focus_transition(
        now + Duration::from_secs(3),
        || Ok(Some(target.pid)),
        |_| Ok(Some(target.id)),
    )
    .unwrap();
    let mut entries = candidates::collect(&app.tracker, Mode::AllWindows, Some(target.pid));
    app.history.order(&mut entries, app.history.current_focus());
    assert_eq!(
        app.switching
            .navigation_cursor(&mut entries, Some(target.pid), |_, _| Ok(true))
            .unwrap(),
        None
    );
    assert_eq!(entries[1].pid, other.pid);
}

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
        assert!(!switching.admit(input, Instant::now()).unwrap());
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
            .admit(Input::new(Action::Commit).unwrap(), Instant::now())
            .unwrap()
    );
    assert!(
        switching
            .admit(Input::new(Action::Cancel).unwrap(), Instant::now())
            .unwrap()
    );
    switching.cancel(false);
    let mut next = cycle(Mode::AllWindows);
    next.pressed_at = first.pressed_at + STARTUP_TIMEOUT;
    switching.wait_for_startup(8, next);
    let release = Input::new(Action::Commit).unwrap();
    assert!(!switching.admit(release, next.pressed_at).unwrap());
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

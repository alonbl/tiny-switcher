use super::*;

#[test]
fn command_w_targets_only_the_presented_highlight_and_keeps_switching() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    let mut close = Input::new(Action::CloseSelected).unwrap();
    close.uptime_ns = 100;
    app.apply_input(close).unwrap();
    app.switching.set_panel_frame([0., 0., 300., 200.], 101);
    app.apply_input(close).unwrap();
    close.uptime_ns = 102;
    // The empty tracker identifies the requested window without closing real ones.
    assert_eq!(
        app.apply_input(close).unwrap_err().to_string(),
        "Selected window 20 has closed"
    );
    app.action(Action::Navigate(Direction::Left)).unwrap();
    app.ui.replace_highlight(3);
    app.apply_input(close).unwrap();
    app.ui.highlighted(generation, 3, 103);
    app.apply_input(close).unwrap();
    close.uptime_ns = 104;
    assert_eq!(
        app.apply_input(close).unwrap_err().to_string(),
        "Selected window 10 has closed"
    );
    app.handle_input(close).unwrap();
    assert!(app.ui.accepts(generation));
    app.action(Action::Cancel).unwrap();
    assert!(!app.ui.accepts(generation));
}

#[test]
fn command_w_does_not_quit_an_app_that_replaced_the_selected_window() {
    let (_directory, _events, mut app) = fixture();
    let pid = i32::MAX;
    app.switching.session_mut().unwrap().entries[1].pid = pid;
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.switching.set_panel_frame([0., 0., 300., 200.], 1);
    app.tracker.fixture_windowless(pid, Some(42));
    app.switching.overlay_revision = u64::MAX;
    app.action(Action::CloseSelected).unwrap();
    let session = app.switching.session().unwrap();
    assert_eq!(session.highlight_identity(), Some((pid, None)));
    assert!(!session.has_close_requests());
}

#[test]
fn command_w_on_an_application_requests_normal_quit() {
    let (_directory, _events, mut app) = fixture();
    let pid = i32::MAX;
    app.tracker.fixture_windowless(pid, Some(42));
    let entries = candidates::collect(&app.tracker, Mode::AllWindows, None);
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.switching.set_panel_frame([0., 0., 300., 200.], 1);
    let error = app.action(Action::CloseSelected).unwrap_err();
    assert_eq!(error.to_string(), format!("Application {pid} has exited"));
}

#[test]
fn early_arrows_and_cycles_commit_in_order_only_after_the_current_layout_arrives() {
    let (_directory, _events, mut app) = fixture();
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        (1..=8).map(entry).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Up)).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Commit).unwrap();
    assert!(app.ui.accepts(generation));
    app.layout(
        generation.next().unwrap(),
        NonZeroUsize::new(3).unwrap(),
        Instant::now(),
    )
    .unwrap();
    assert_eq!(app.switching.session().unwrap().selected, 0);
    let error = app
        .layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap_err();
    // The empty tracker proves which target was dispatched without focusing real windows.
    assert!(error.to_string().contains("Selected window 8 has closed"));
    assert!(app.switching.session().is_none());
    assert!(!app.ui.accepts(generation));
    app.layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap();
    app.action(Action::Commit).unwrap();
}

#[test]
fn linear_cycling_commits_without_a_layout_response() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let error = app.action(Action::Commit).unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(app.switching.session().is_none());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn cancellation_retires_arrows_waiting_for_layout() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Navigate(Direction::Right)).unwrap();
    app.action(Action::Cancel).unwrap();
    app.drain_actions().unwrap();
    app.layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap();
    assert!(app.switching.session().is_none());
    assert!(app.switching.pending_actions.is_empty());
    assert!(!app.ui.accepts(generation));
}

#[test]
fn mode_change_cannot_replace_an_expired_layout_before_maintenance() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let generation = app.ui.generation();
    app.apply_input_at(
        Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap(),
        Instant::now() + Duration::from_secs(3),
    )
    .unwrap();
    assert!(!app.switching.active());
    assert_eq!(app.ui.generation(), generation);
    assert!(!app.ui.accepts(generation));
}

#[test]
fn expired_layout_rejects_release_and_confirmation_without_queued_navigation() {
    for action in [Action::Commit, Action::Confirm] {
        let (_directory, _events, mut app) = fixture();
        app.ui
            .begin_session(app.switching.session().unwrap(), Instant::now())
            .unwrap();
        let generation = app.ui.generation();
        app.apply_input_at(
            Input::new(action).unwrap(),
            Instant::now() + Duration::from_secs(3),
        )
        .unwrap();
        assert!(!app.switching.active());
        assert!(!app.ui.accepts(generation));
        assert!(app.history.transition.target().is_none());
    }
}

#[test]
fn expired_layout_cannot_dispatch_a_deferred_commit_before_maintenance() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.layout(
        generation,
        NonZeroUsize::MIN,
        Instant::now() + Duration::from_secs(3),
    )
    .unwrap();
    assert!(!app.switching.active());
    assert!(!app.ui.accepts(generation));
}

#[test]
fn cmd_w_monitor_never_follows_a_queued_switch_to_another_app() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.tracker.fixture_initializing();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::CloseRequested).unwrap();
    assert_eq!(app.switching.pending_actions.len(), 3);
    assert!(app.pending_close.is_none());
    app.tracker.fixture_windows();
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.session().unwrap().is_committing());
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::CloseRequested).unwrap();
    assert_eq!(app.switching.pending_actions.len(), 1);
    assert_eq!(
        app.switching.pending_actions[0].action,
        Action::Cycle(Mode::AllWindows, CycleDirection::Forward)
    );
    assert!(app.pending_close.is_none());
    app.action(Action::Cancel).unwrap();
}

#[test]
fn startup_replays_queued_navigation_only_before_the_deadline() {
    for (delay_ms, replay) in [(1999, true), (2000, false), (2001, false)] {
        let (_directory, _events, app) = make_fixture(true);
        let mut sequence = GestureSequence {
            app,
            now: Instant::now(),
        };
        sequence.app.tracker.fixture_initializing();
        sequence.press(Action::Cycle(Mode::AppWindows, CycleDirection::Forward));
        sequence.press(Action::Navigate(Direction::Down));
        sequence.press(Action::Commit);
        sequence.complete_inventory_after(Duration::from_millis(delay_ms));
        assert!(sequence.app.switching.pending_actions.is_empty());
        assert_eq!(sequence.app.switching.active(), replay);
        if replay {
            assert!(sequence.app.switching.session().unwrap().is_committing());
            sequence.press(Action::Cancel);
        }
    }
}

#[test]
fn escape_retires_unacknowledged_cycles_queued_behind_a_release() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    let cycle = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.apply_input(cycle).unwrap();
    app.action(Action::Commit).unwrap();
    let escape = Input::new(Action::Cancel).unwrap();
    let next = Input::new(cycle.action).unwrap();
    app.apply_input(escape).unwrap();
    assert!(cycle.is_cancelled());
    assert!(!next.is_cancelled());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn missing_layout_cancels_waiting_and_queued_gestures_and_retires_late_replies() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let now = Instant::now() + Duration::from_secs(3);
    assert!(app.check_gesture_timeout(now).unwrap());
    assert!(!app.check_gesture_timeout(now).unwrap());
    assert!(app.switching.session().is_none());
    assert!(app.switching.pending_actions.is_empty());
    assert!(!app.ui.accepts(generation));
    app.layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap();
    app.drain_actions().unwrap();
    app.action(Action::Commit).unwrap();
    assert!(app.switching.session().is_none());
}

#[test]
fn later_gesture_survives_a_deferred_commit_even_when_the_old_target_closed() {
    let (_directory, _events, mut app) = fixture();
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        (1..=8).map(entry).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Up)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Navigate(Direction::Right)).unwrap();
    app.drain_actions().unwrap();
    assert_eq!(
        app.switching
            .pending_actions
            .iter()
            .map(|input| input.action)
            .collect::<Vec<_>>(),
        [
            Action::Cycle(Mode::AllWindows, CycleDirection::Forward),
            Action::Navigate(Direction::Right)
        ]
    );
    let error = app
        .layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap_err();
    assert!(error.to_string().contains("Selected window 7 has closed"));
    assert!(app.switching.session().is_none());
    assert_eq!(app.switching.pending_actions.len(), 2);

    // Seed candidates for the next gesture without querying the real desktop.
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        (1..=8).map(entry).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.switching
        .session_mut()
        .unwrap()
        .set_columns(NonZeroUsize::new(3).unwrap());
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.drain_actions().unwrap();
    assert_eq!(app.switching.session().unwrap().selected, 2);
    assert!(app.switching.pending_actions.is_empty());
    let error = app.action(Action::Commit).unwrap_err();
    assert!(error.to_string().contains("Selected window 3 has closed"));
    assert!(app.switching.session().is_none());
}

#[test]
fn deferred_gesture_queue_overflow_cancels_instead_of_replaying_partial_input() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    for _ in 0..128 {
        app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
            .unwrap();
    }
    app.handle_input(Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap())
        .unwrap();
    assert!(app.switching.session().is_none());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn later_release_is_replayed_after_the_earlier_layout_commit() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Commit).unwrap();
    assert_eq!(
        app.switching
            .pending_actions
            .iter()
            .map(|input| input.action)
            .collect::<Vec<_>>(),
        [
            Action::Cycle(Mode::AllWindows, CycleDirection::Forward),
            Action::Commit
        ]
    );
    app.switching
        .left_down(input::next_sequence().unwrap(), 100, Instant::now())
        .unwrap();
    app.layout(generation, NonZeroUsize::new(1).unwrap(), Instant::now())
        .unwrap_err();
    assert!(app.switching.session().is_none());
    assert_eq!(app.switching.pending_actions.len(), 2);
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        vec![entry(10), entry(20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.drain_actions().unwrap();
    assert!(app.switching.session().is_none());
    assert!(app.switching.pending_actions.is_empty());
}

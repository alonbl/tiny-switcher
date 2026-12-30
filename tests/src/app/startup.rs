use super::*;

#[test]
fn initial_foreground_app_keeps_its_place_when_windows_arrive_after_switching_away() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.history = History::default();
    app.tracker.fixture_initializing();
    app.observe_frontmost(pid, Ok(None));
    app.history.observe(pid + 1, Some(30));
    app.tracker.fixture_windows();
    app.reconcile_window_ranks();
    let mut entries = [
        Entry {
            pid: pid + 2,
            ..entry(10)
        },
        Entry { pid, ..entry(10) },
    ];
    app.history.order(&mut entries, None);
    assert_eq!(entries[0].pid, pid);
    assert_eq!(app.history.window_rank(pid, 10), 0);
}

#[test]
fn only_confirmed_windowless_apps_stop_inheriting_startup_recency() {
    for (complete, unresolved, inherits) in [
        (true, None, false),
        (false, None, true),
        (true, Some(10), true),
    ] {
        let (_directory, _events, mut app) = fixture();
        let pid = std::process::id() as i32;
        app.history = History::default();
        app.history.observe(pid + 1, Some(11));
        app.tracker.fixture_initializing();
        app.history.observe_loading(pid);
        app.tracker.fixture_inventory(pid, unresolved);
        app.tracker.fixture_finish_enumeration(pid, complete);
        app.reconcile_window_ranks();
        app.history.observe(pid + 2, Some(22));
        app.tracker.fixture_windows();
        app.reconcile_window_ranks();
        let mut entries = [
            Entry { pid, ..entry(10) },
            Entry {
                pid: pid + 1,
                ..entry(11)
            },
        ];
        app.history.order(&mut entries, None);
        assert_eq!(entries[0].pid == pid, inherits);
    }
}

#[test]
fn late_windows_share_the_loading_apps_rank_until_window_focus_is_observed() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.history = History::default();
    app.history.observe(pid + 1, Some(11));
    app.tracker.fixture_initializing();
    app.activated(&mut EventBatch::default(), pid, true, Some(pid))
        .unwrap();
    app.tracker.fixture_finish_enumeration(pid, false);
    app.history.observe(pid + 2, Some(22));
    app.tracker.fixture_windows();
    app.reconcile_window_ranks();
    let mut entries = [
        Entry {
            pid: pid + 1,
            ..entry(11)
        },
        Entry { pid, ..entry(10) },
        Entry { pid, ..entry(20) },
        Entry {
            pid: pid + 2,
            ..entry(22)
        },
    ];
    app.history.order(&mut entries, None);
    assert_eq!(
        entries.each_ref().map(|e| e.pid),
        [pid + 2, pid, pid, pid + 1]
    );
    assert_eq!(app.history.current_focus(), Some((pid + 2, Some(22))));
    assert_eq!(app.history.window_rank(pid, 10), 0);
    app.history.observe(pid, Some(20));
    app.history.order(&mut entries, None);
    assert_eq!(
        entries.each_ref().map(|e| e.window_id.unwrap()),
        [20, 22, 10, 11]
    );
    app.history
        .forget_window(crate::model::WindowKey { pid, id: 10 });
    app.history.order(&mut entries, None);
    assert_eq!(entries.map(|e| e.window_id.unwrap()), [20, 22, 11, 10]);
}

#[test]
fn stale_activation_does_not_interrupt_the_current_startup_gesture() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.tracker.fixture_initializing();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    let mut batch = EventBatch::default();
    app.activated(&mut batch, pid + 1, false, Some(pid))
        .unwrap();
    assert!(app.switching.active());
    assert!(batch.refresh.is_empty());
    app.activated(&mut batch, pid + 1, false, Some(pid + 1))
        .unwrap();
    assert!(!app.switching.active());
}

#[test]
fn first_shortcut_waits_for_inventory_before_resolving_a_windowless_app() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let previous = crate::model::WindowKey {
        pid: target.pid + 1,
        id: 30,
    };
    app.tracker.fixture_close_source(previous);
    app.tracker.fixture_initializing();
    app.history = History::default();
    app.history.observe(previous.pid, Some(previous.id));
    app.history.observe_loading(target.pid);
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, Instant::now());
    let input = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AllWindows,
        CycleDirection::Forward,
        input,
        Some(target.pid),
    )
    .unwrap();
    app.advance_activation(&mut EventBatch::default()).unwrap();
    assert_eq!(app.activation_read.as_ref().unwrap().pid, target.pid);
    app.activation_read
        .as_mut()
        .unwrap()
        .fixture_retain_element();
    app.observe_focus(&mut EventBatch::default(), target.pid, None);
    let read = app.activation_read.as_ref().unwrap();
    assert_eq!(read.pid, target.pid);
    assert!(!read.has_retained_element());
    app.tracker.fixture_windows();
    app.tracker
        .fixture_close_window(crate::model::WindowKey { id: 20, ..target });
    app.reconcile_window_ranks();
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.session().is_none());
    app.activation_read = None;
    app.history.observe_representative(target);
    app.resume_startup(Instant::now()).unwrap();
    let selected = app.switching.session().unwrap().commit_target().unwrap();
    assert_eq!(
        (selected.pid, selected.window_id),
        (previous.pid, Some(previous.id))
    );
    assert_eq!(app.history.current_window(target.pid), None);
}

#[test]
fn shortcut_before_initial_inventory_reaches_swift_after_the_first_batch() {
    for mode in [Mode::AppWindows, Mode::AllWindows] {
        let (_directory, events, mut app) = make_fixture(true);
        app.tracker.fixture_initializing();
        let now = Instant::now();
        let mut maintenance = Maintenance {
            reconciliation: now,
            last_permissions: None,
        };
        let mut batch = EventBatch::default();
        let mut input = Input::new(Action::Cycle(mode, CycleDirection::Forward)).unwrap();
        input.pressed_at = now - Duration::from_millis(350);
        assert!(
            app.handle_event(
                Event::Input(input),
                &mut batch,
                &mut Controls,
                &mut maintenance
            )
            .unwrap()
        );
        app.drain_actions().unwrap();
        assert!(app.switching.active());
        assert!(app.switching.session().is_none());
        app.tracker.fixture_windows();
        app.finish_batch(batch, &mut Controls, &mut maintenance, now)
            .unwrap();
        expect_layout(&mut app, &events);
        app.maintain(&mut maintenance, now, || true, || false)
            .unwrap();
        expect_selection(&app, &events, 20);
        app.action(Action::Cancel).unwrap();
    }
}

#[test]
fn shortcut_waits_for_missing_focus_and_replays_after_an_ax_observation() {
    let (_directory, events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.history = History::default();
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(Mode::AppWindows, CycleDirection::Forward, input, Some(pid))
        .unwrap();
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.session().is_none());
    app.observe_focus(&mut EventBatch::default(), pid, Some(10));
    // Pin the fixture frontmost without consulting the desktop.
    app.history.transition.begin(
        crate::model::WindowKey { pid, id: 10 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.pending_actions.is_empty());
    expect_layout(&mut app, &events);
    assert_eq!(app.switching.session().unwrap().selected, 1);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn uncached_foreground_window_waits_for_enumeration_before_replaying_release() {
    for focus_first in [true, false] {
        let (_directory, events, mut app) = make_fixture(true);
        let pid = std::process::id() as i32;
        app.tracker.apps.get_mut(&pid).unwrap().windows = Default::default();
        if focus_first {
            app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
                .unwrap();
        } else {
            app.history = History::default();
            let input =
                Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
            app.cycle_for_frontmost(Mode::AppWindows, CycleDirection::Forward, input, Some(pid))
                .unwrap();
            let mut batch = EventBatch::default();
            app.observe_focus(&mut batch, pid, Some(10));
            for target in batch.refresh {
                app.tracker.queue_refresh(target);
            }
            app.history.transition.begin(
                crate::model::WindowKey { pid, id: 10 },
                SessionGeneration::INITIAL,
                Instant::now(),
            );
        }
        app.action(Action::Navigate(Direction::Down)).unwrap();
        app.action(Action::Commit).unwrap();
        app.resume_startup(Instant::now()).unwrap();
        assert!(app.tracker.enumerating(pid));
        assert!(app.switching.session().is_none());
        assert!(events.try_recv().is_err());
        app.tracker.fixture_windows();
        app.resume_startup(Instant::now()).unwrap();
        let session = app.switching.session().unwrap();
        assert!(session.is_committing());
        assert_eq!(session.entries[session.selected].window_id, Some(20));
        app.action(Action::Cancel).unwrap();
    }
}

#[test]
fn cancelling_a_switch_releases_priority_without_dropping_the_refresh() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.tracker.apps.get_mut(&pid).unwrap().windows = Default::default();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.prioritize_pending_switch();
    assert_eq!(app.tracker.fixture_priority(), Some(pid));
    app.action(Action::Cancel).unwrap();
    assert_eq!(app.tracker.fixture_priority(), None);
    assert!(app.tracker.enumerating(pid));
}

#[test]
fn release_or_return_during_initial_inventory_can_be_cancelled_before_replay() {
    for action in [Action::Commit, Action::Confirm] {
        let (_directory, _events, mut app) = make_fixture(true);
        app.tracker.fixture_initializing();
        app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
            .unwrap();
        app.action(action).unwrap();
        assert_eq!(app.switching.pending_actions.len(), 2);
        app.action(Action::Cancel).unwrap();
        app.tracker.fixture_windows();
        app.resume_startup(Instant::now()).unwrap();
        assert!(!app.switching.active());
        assert!(app.switching.pending_actions.is_empty());
    }
}

#[test]
fn lock_screen_does_not_turn_unfocused_startup_windows_into_previous_targets() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.history = History::default();
    app.history.observe(pid + 1, Some(30));
    app.history.observe_loading(pid);
    app.reconcile_window_ranks();
    app.suspend_workspace(input::latest_sequence()).unwrap();
    let mut batch = EventBatch::default();
    app.activated(&mut batch, pid + 2, false, Some(pid + 2))
        .unwrap();
    app.activated(&mut batch, pid, true, Some(pid)).unwrap();
    app.history.observe_activation(pid, Some(10));
    let mut entries = [
        Entry { pid, ..entry(20) },
        Entry {
            pid: pid + 1,
            ..entry(30)
        },
    ];
    app.history.order(&mut entries, None);
    assert_eq!(entries[0].pid, pid + 1);
}

#[test]
fn wake_rechecks_same_app_focus_without_losing_previous_window_recency() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = app.history.transition.target().unwrap().pid;
    app.suspend_workspace(input::latest_sequence()).unwrap();
    let mut batch = EventBatch::default();
    app.handle_event(
        Event::Focus(pid, Ok(native::Focus::Window(99.try_into().unwrap()))),
        &mut batch,
        &mut Controls,
        &mut Maintenance {
            reconciliation: Instant::now(),
            last_permissions: None,
        },
    )
    .unwrap();
    assert!(batch.refresh.is_empty());
    assert_eq!(app.history.current_focus(), None);
    app.workspace_resumed(&mut batch, None);
    assert!(app.awaiting_workspace_activation);
    app.workspace_resumed(&mut batch, Some(pid));
    assert!(app.take_workspace_recovery(&mut batch));
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
    let input = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(Mode::AllWindows, CycleDirection::Forward, input, Some(pid))
        .unwrap();
    assert!(app.switching.session().is_none());
    assert_eq!(app.activation_read.take().unwrap().pid, pid);
    assert!(app.history.observe_activation(pid, Some(20)));
    app.history.transition.begin(
        crate::model::WindowKey { pid, id: 20 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    app.resume_startup(Instant::now()).unwrap();
    assert_eq!(
        app.switching
            .session()
            .unwrap()
            .commit_target()
            .unwrap()
            .window_id,
        Some(10)
    );
}

#[test]
fn suspension_retires_repeats_but_not_presses_after_the_notification() {
    let (_directory, _events, mut app) = fixture();
    let cycle = Action::Cycle(Mode::AllWindows, CycleDirection::Forward);
    let repeat = Input::new(cycle).unwrap();
    let cutoff = input::latest_sequence();
    let next = Input::new(cycle).unwrap();
    let mut batch = EventBatch::default();
    let mut maintenance = Maintenance {
        reconciliation: Instant::now(),
        last_permissions: None,
    };
    for event in [Event::WorkspaceSuspended(cutoff), Event::Input(repeat)] {
        app.handle_event(event, &mut batch, &mut Controls, &mut maintenance)
            .unwrap();
    }
    assert!(app.awaiting_workspace_activation);
    assert!(!app.switching.active());
    assert!(repeat.is_cancelled());
    assert!(!next.is_cancelled());
}

#[test]
fn sleep_retires_inflight_discovery_even_if_results_arrive_after_unlock() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.scan = DiscoveryState::Running;
    app.suspend_workspace(input::latest_sequence()).unwrap();
    assert!(app.switching.session().is_none());
    app.awaiting_workspace_activation = false;
    app.discover().unwrap();
    let refresh = app.switching.overlay_refresh;
    app.discovered(vec![discovery::RemoteWindow {
        pid: 42,
        id: 10,
        element_id: 1,
    }]);
    assert_eq!(app.switching.overlay_refresh, refresh);
    let now = Instant::now();
    app.discovery_finished(false, now);
    assert!(matches!(
        app.scan,
        DiscoveryState::Ready {
            restart: true,
            retry_at: Some(due)
        } if due == now + DISCOVERY_PAUSE
    ));
}

use super::*;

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
    app.inherit_startup_ranks();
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
fn release_during_initial_inventory_can_be_cancelled_before_replay() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.tracker.fixture_initializing();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Commit).unwrap();
    assert_eq!(app.switching.pending_actions.len(), 2);
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    app.resume_startup(Instant::now()).unwrap();
    assert!(!app.switching.active());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn sleep_retires_inflight_discovery_even_if_results_arrive_after_unlock() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.scan = DiscoveryState::Running;
    app.suspend_workspace().unwrap();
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

use super::*;

#[test]
fn window_notification_queues_refresh_before_a_same_batch_commit() {
    let (_directory, _events, mut app) = fixture();
    let pid = std::process::id() as i32;
    app.tracker.fixture_windows();
    assert!(!app.tracker.enumerating(pid));
    app.handle_event(
        Event::Refresh(pid),
        &mut EventBatch::default(),
        &mut Controls,
        &mut Maintenance {
            reconciliation: Instant::now(),
            last_permissions: None,
        },
    )
    .unwrap();
    assert!(app.tracker.enumerating(pid));
}

#[test]
fn known_activation_only_refreshes_the_affected_application() {
    let (_directory, _events, mut app) = fixture();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let mut batch = EventBatch::default();
    app.activated(&mut batch, pid, true, Some(pid)).unwrap();
    assert!(!batch.synchronized);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
    app.observe_focus(&mut batch, pid, Some(99));
    assert!(app.activation_read.is_none());
    assert_eq!(app.history.current_window(pid), Some(99));
    assert_eq!(batch.refresh, HashSet::from([pid]));
}

#[test]
fn windowless_notification_restarts_a_pending_activation_outside_switching() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    app.history = History::default();
    app.history.observe(target.pid + 1, Some(30));
    app.tracker
        .fixture_close_window(crate::model::WindowKey { id: 20, ..target });
    let mut batch = EventBatch::default();
    app.activated(&mut batch, target.pid, true, Some(target.pid))
        .unwrap();
    app.activation_read
        .as_mut()
        .unwrap()
        .fixture_retain_element();
    app.observe_focus(&mut batch, target.pid, None);
    let read = app.activation_read.as_ref().unwrap();
    assert_eq!(read.pid, target.pid);
    assert!(!read.has_retained_element());
    assert_eq!(app.history.current_window(target.pid), None);
}

#[test]
fn discovering_a_sibling_retires_app_recency_and_rechecks_focus() {
    let (_directory, _events, mut app) = make_fixture(true);
    let key = app.history.transition.target().unwrap();
    app.history = History::default();
    app.history.observe(key.pid + 1, Some(30));
    app.tracker.fixture_close_source(key);
    app.history.observe_loading(key.pid);
    app.reconcile_window_ranks();
    app.history.observe_representative(key);
    app.reconcile_window_ranks();
    assert_eq!(app.history.current_entry(key.pid), Some(key.id));

    app.tracker.fixture_windows();
    app.reconcile_window_ranks();
    assert_eq!(app.history.current_entry(key.pid), None);
    let mut entries = [
        Entry {
            pid: key.pid,
            ..entry(key.id)
        },
        Entry {
            pid: key.pid + 1,
            ..entry(30)
        },
    ];
    app.history.order(&mut entries, None);
    assert_eq!(entries[0].pid, key.pid + 1);
    let input = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AllWindows,
        CycleDirection::Forward,
        input,
        Some(key.pid),
    )
    .unwrap();
    assert_eq!(app.activation_read.unwrap().pid, key.pid);
    app.history.observe(key.pid + 2, Some(40));
    app.history.order(&mut entries, None);
    assert_eq!(entries[0].pid, key.pid);
}

#[test]
fn confirmed_closure_requires_fresh_focus_before_the_next_shortcut() {
    let (_directory, _events, mut app) = make_fixture(true);
    let key = app.history.transition.target().unwrap();
    app.history.transition.cancel();
    app.tracker.fixture_close_window(key);
    let now = Instant::now();
    let mut maintenance = Maintenance {
        reconciliation: now,
        last_permissions: None,
    };
    app.finish_batch(EventBatch::default(), &mut Controls, &mut maintenance, now)
        .unwrap();
    assert_eq!(app.history.current_focus(), Some((key.pid, None)));
    assert_eq!(app.history.window_rank(key.pid, key.id), 0);
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, key.pid);
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AppWindows,
        CycleDirection::Forward,
        input,
        Some(key.pid),
    )
    .unwrap();
    assert_eq!(app.activation_read.as_ref().unwrap().pid, key.pid);
    assert!(!app.tracker.enumerating(key.pid));
}

#[test]
fn departing_switch_target_recovers_foreground_once_without_reviving_the_pid() {
    for stale_front in [false, true] {
        let (_directory, _events, mut app) = make_fixture(true);
        let pid = app.history.transition.target().unwrap().pid;
        let other = pid + 1;
        assert!(!app.history.observe(other, Some(30)));
        app.activation_read = Some(native::ActivationRead::new(pid));
        app.forget_app(pid, || Ok(Some(if stale_front { pid } else { other })))
            .unwrap();
        let expected = (!stale_front).then_some(other);
        assert_eq!(app.history.transition.target(), None);
        assert_eq!(app.history.current_focus(), expected.map(|id| (id, None)));
        assert_eq!(app.activation_read.as_ref().map(|read| read.pid), expected);
        assert_eq!(app.history.window_rank(pid, 10), 0);
        app.forget_app(pid, || panic!("duplicate departure"))
            .unwrap();
    }
}

#[test]
fn closing_a_pending_target_rechecks_the_actual_foreground_before_the_deadline() {
    let (_directory, _events, mut app) = make_fixture(true);
    let mut target = app.history.transition.target().unwrap();
    target.id = 20;
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, Instant::now());
    let front = target.pid + 1;
    assert!(!app.history.observe(front, Some(30)));
    app.tracker.fixture_close_window(target);
    let closed = app.tracker.reconcile().newly_closed;
    assert_eq!(closed, [target]);
    app.reconcile_closed_windows(closed, || Ok(Some(front)))
        .unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_focus(), Some((front, None)));
    assert_eq!(app.activation_read.as_ref().unwrap().pid, front);
    assert!(app.history.observe_activation(front, Some(40)));
    assert_eq!(app.history.current_window(front), Some(40));
    assert_eq!(app.history.window_rank(front, 30), 0);
    let closed = app.tracker.reconcile().newly_closed;
    assert!(closed.is_empty());
    app.reconcile_closed_windows(closed, || panic!("already reconciled"))
        .unwrap();
}

#[test]
fn interaction_rechecks_guarded_focus_before_selecting_the_previous_window() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = app.history.transition.target().unwrap().pid;
    let mut batch = EventBatch::default();
    app.observe_focus(&mut batch, pid, Some(20));
    assert_eq!(app.history.current_window(pid), Some(10));

    app.user_interaction(|| Ok(Some(pid))).unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_window(pid), None);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
    app.user_interaction(|| panic!("no transition to interrupt"))
        .unwrap();
    assert!(app.history.observe_activation(pid, Some(20)));
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(Mode::AppWindows, CycleDirection::Forward, input, Some(pid))
        .unwrap();
    let session = app.switching.session().unwrap();
    assert_eq!(session.entries[session.selected].window_id, Some(10));
}

#[test]
fn rejected_sibling_notification_does_not_finish_a_pending_shortcut() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    app.history = History::default();
    app.history.observe(target.pid, Some(20));
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, Instant::now());
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AppWindows,
        CycleDirection::Forward,
        input,
        Some(target.pid),
    )
    .unwrap();
    let mut batch = EventBatch::default();
    app.observe_focus(&mut batch, target.pid, Some(20));
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.session().is_none());
    assert_eq!(app.activation_read.as_ref().unwrap().pid, target.pid);
    app.observe_focus(&mut batch, target.pid, Some(target.id));
    app.resume_startup(Instant::now()).unwrap();
    assert_eq!(
        app.switching
            .session()
            .unwrap()
            .commit_target()
            .unwrap()
            .window_id,
        Some(20)
    );
}

#[test]
fn shortcut_rechecks_the_foreground_target_before_the_transition_deadline() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let previous = crate::model::WindowKey {
        pid: target.pid + 1,
        id: 30,
    };
    app.tracker.fixture_close_source(previous);
    app.tracker
        .fixture_close_window(crate::model::WindowKey { id: 20, ..target });
    app.history = History::default();
    app.history.observe(previous.pid, Some(previous.id));
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, Instant::now());
    app.history.observe_representative(target);
    let input = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AllWindows,
        CycleDirection::Forward,
        input,
        Some(target.pid),
    )
    .unwrap();
    assert_eq!(app.activation_read.take().unwrap().pid, target.pid);
    assert_eq!(app.history.current_entry(target.pid), None);
    assert!(app.switching.session().is_none());
    app.history.observe_representative(target);
    app.resume_startup(Instant::now()).unwrap();
    let session = app.switching.session().unwrap();
    assert_eq!(session.entries[session.selected].pid, previous.pid);
    assert_eq!(app.history.current_window(target.pid), None);
}

#[test]
fn verification_timeout_requires_fresh_focus_before_cycling_in_the_same_app() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let now = Instant::now();
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, now);
    assert!(!app.history.observe(target.pid, Some(20)));
    app.check_focus_transition(
        now + Duration::from_secs(3),
        || Ok(Some(target.pid)),
        |_| Err(anyhow::anyhow!("AX timeout")),
    )
    .unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_focus(), Some((target.pid, None)));
    assert_eq!(app.activation_read.as_ref().unwrap().pid, target.pid);
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AppWindows,
        CycleDirection::Forward,
        input,
        Some(target.pid),
    )
    .unwrap();
    assert!(app.switching.session().is_none());
    assert!(app.switching.active());
    app.observe_focus(&mut EventBatch::default(), target.pid, Some(20));
    assert_eq!(app.history.current_window(target.pid), Some(20));
    assert!(app.activation_read.is_none());
}

#[test]
fn verification_without_a_focused_window_retires_the_older_activation_read() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let now = Instant::now();
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, now);
    app.activation_read = Some(native::ActivationRead::new(target.pid));
    app.check_focus_transition(now, || panic!("not due"), |_| panic!("not due"))
        .unwrap();
    assert!(app.activation_read.is_some());
    app.check_focus_transition(
        now + Duration::from_secs(3),
        || Ok(Some(target.pid)),
        |_| Ok(None),
    )
    .unwrap();
    assert_eq!(app.history.current_focus(), Some((target.pid, None)));
    assert!(app.activation_read.is_none());
}

#[test]
fn focus_verification_discards_a_window_from_an_app_that_lost_foreground() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let now = Instant::now();
    let next = target.pid + 1;
    app.history = History::default();
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, now);
    let front = std::cell::Cell::new(target.pid);
    app.check_focus_transition(
        now + Duration::from_secs(3),
        || Ok(Some(front.get())),
        |pid| {
            assert_eq!(pid, target.pid);
            front.set(next);
            Ok(Some(target.id))
        },
    )
    .unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_focus(), Some((next, None)));
    assert_eq!(app.history.window_rank(target.pid, target.id), 0);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, next);
}

#[test]
fn unresolved_focus_preserves_recency_until_a_new_observation() {
    let (_directory, _events, mut app) = fixture();
    let mut batch = EventBatch::default();
    app.history.observe(42, Some(10));
    app.activation_read = Some(native::ActivationRead::new(42));
    app.retry_focus(&mut batch, 42);
    assert_eq!(app.history.current_window(42), None);
    assert!(app.history.window_rank(42, 10) > 0);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, 42);
    assert!(batch.refresh.contains(&42));
    app.observe_focus(&mut batch, 42, Some(20));
    assert_eq!(app.history.current_window(42), Some(20));
}

#[test]
fn shortcut_shares_unresolved_focus_read_without_skipping_the_previous_window() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.history.transition.cancel();
    app.history.observe(pid, Some(10));
    let rank = app.history.window_rank(pid, 10);
    let mut batch = EventBatch::default();
    app.retry_focus(&mut batch, pid);
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(Mode::AppWindows, CycleDirection::Forward, input, Some(pid))
        .unwrap();
    assert!(app.switching.session().is_none());
    assert_eq!(app.history.window_rank(pid, 10), rank);
    app.observe_focus(&mut batch, pid, Some(20));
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
fn unreadable_front_window_preserves_app_focus_until_ax_recovers() {
    let (_directory, _events, mut app) = fixture();
    app.history.observe(17, Some(9));
    app.observe_frontmost(42, Err(anyhow::anyhow!("AX timeout")));
    assert_eq!(app.history.current_focus(), Some((42, None)));
    app.observe_frontmost(42, Ok(Some(10)));
    assert_eq!(app.history.current_window(42), Some(10));
}

#[test]
fn late_activation_failure_keeps_new_layout_and_navigation_active() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let previous = app.ui.generation();
    app.action(Action::Cancel).unwrap();
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        vec![entry(10), entry(20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let current = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.report_activation_error(previous, "Previous switch failed")
        .unwrap();
    assert!(app.ui.accepts(current));
    app.layout(current, NonZeroUsize::new(1).unwrap(), Instant::now())
        .unwrap();
    assert_eq!(app.switching.session().unwrap().selected, 1);
}

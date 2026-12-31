use super::*;

#[test]
fn coverage_check_is_once_per_switch_and_independent_of_focus_verification() {
    let mut history = History::default();
    let now = Instant::now();
    let target = WindowKey { pid: 1, id: 2 };
    let generation = SessionGeneration::INITIAL;
    history.transition.begin(target, generation, now);
    let due = now + Duration::from_millis(150);
    assert_eq!(history.transition.take_coverage_check(now), None);
    assert!(history.observe(target.pid, Some(target.id)));
    assert_eq!(
        history.transition.take_coverage_check(due).unwrap().0,
        target
    );
    assert_eq!(history.transition.take_coverage_check(due), None);
    assert_eq!(
        history.transition.due(now + Duration::from_secs(2)),
        Some((target, generation))
    );

    history.transition.begin(target, generation, now);
    history.transition.cancel();
    assert_eq!(history.transition.take_coverage_check(due), None);
    history.transition.begin(target, generation, now);
    history
        .transition
        .begin(WindowKey { id: 3, ..target }, generation, due);
    assert_eq!(history.transition.take_coverage_check(due), None);
    assert_eq!(
        history
            .transition
            .take_coverage_check(now + Duration::from_secs(1)),
        None
    );
}

#[test]
fn replacement_and_termination_retire_focus_deadlines() {
    let mut history = History::default();
    let now = Instant::now();
    let key = WindowKey { pid: 1, id: 2 };
    history
        .transition
        .begin(key, SessionGeneration::INITIAL, now);
    history.transition.begin(
        key,
        SessionGeneration::fixture(2),
        now + Duration::from_secs(1),
    );
    assert_eq!(history.transition.due(now + Duration::from_secs(2)), None);
    assert_eq!(
        history.transition.due(now + Duration::from_secs(3)),
        Some((key, SessionGeneration::fixture(2)))
    );
    assert_eq!(history.forget(1), Some(SessionGeneration::fixture(2)));
    assert_eq!(history.transition.due(now + Duration::from_secs(4)), None);
}

#[test]
fn round_trip_ignores_intermediate_safari_windows_and_stale_activation_reads() {
    let mut history = History::default();
    history.observe(1, Some(10));
    history.observe(1, Some(11));
    history.observe(2, Some(20));
    history.transition.begin(
        WindowKey { pid: 1, id: 11 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    assert!(!history.observe_activation(1, Some(10)));
    assert!(!history.observe(1, Some(10)));
    assert!(history.observe(1, Some(11)));
    assert!(!history.observe_activation(1, Some(10)));
    let mut entries = vec![entry(1, 10), entry(1, 11), entry(2, 20)];
    history.order(&mut entries, Some((1, Some(11))));
    let session = Session::new(
        Mode::AllWindows,
        entries.clone(),
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    assert_eq!(session.entries[session.selected].window_id, Some(20));

    history.transition.begin(
        WindowKey { pid: 2, id: 20 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    assert!(history.observe(2, Some(20)));
    history.order(&mut entries, Some((2, Some(20))));
    let session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    assert_eq!(session.entries[session.selected].window_id, Some(11));
    history.transition.cancel();
    assert!(history.observe(1, Some(10))); // A subsequent real user focus still counts.
}

#[test]
fn failed_or_interrupted_switches_never_promote_the_requested_window() {
    let mut history = History::default();
    history.observe(2, Some(20));
    history.transition.begin(
        WindowKey { pid: 1, id: 11 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    assert!(!history.observe(1, Some(10)));
    history.transition.cancel();
    assert!(history.observe(1, Some(10)));
    assert_eq!(history.window_rank(1, 11), 0);

    history.transition.begin(
        WindowKey { pid: 1, id: 11 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    assert!(!history.observe(3, Some(30)));
    history.transition.cancel(); // User interaction or deadline reconciliation.
    assert!(history.observe(3, Some(30)));
    assert_eq!(history.transition.target(), None);
    assert_eq!(history.window_rank(1, 11), 0);
}

#[test]
fn cross_app_focus_bounces_do_not_enter_the_lru_round_trip() {
    for finder_window in [None, Some(30)] {
        let mut history = History::default();
        history.observe(3, finder_window);
        history.observe(2, Some(20));
        history.observe(1, Some(10));
        let mut finder = entry(3, 30);
        finder.window_id = finder_window;
        let mut entries = vec![entry(1, 10), entry(2, 20), finder];
        history.order(&mut entries, history.current_focus());
        assert_eq!(entries[2].pid, 3);

        for (target, previous) in [
            (WindowKey { pid: 2, id: 20 }, WindowKey { pid: 1, id: 10 }),
            (WindowKey { pid: 1, id: 10 }, WindowKey { pid: 2, id: 20 }),
            (WindowKey { pid: 2, id: 20 }, WindowKey { pid: 1, id: 10 }),
        ] {
            history
                .transition
                .begin(target, SessionGeneration::INITIAL, Instant::now());
            assert!(!history.observe_activation(3, finder_window));
            assert!(!history.observe(3, finder_window));
            assert_eq!(history.transition.target(), Some(target));
            assert!(!history.transition.confirmed());
            assert_eq!(
                history.current_focus(),
                Some((previous.pid, Some(previous.id)))
            );
            assert!(history.observe(target.pid, Some(target.id)));
            assert!(!history.observe_activation(3, finder_window));
            assert!(!history.observe(3, finder_window));
            assert!(history.transition.confirmed());
            for settled in [false, true] {
                if settled {
                    assert!(history.settle_focus(Some((target.pid, Some(target.id)))));
                }
                history.order(&mut entries, history.current_focus());
                assert_eq!(
                    entries.iter().map(|entry| entry.pid).collect::<Vec<_>>(),
                    [target.pid, previous.pid, 3],
                );
                let session = Session::new(
                    Mode::AllWindows,
                    entries.clone(),
                    CycleDirection::Forward,
                    CurrentEntry::Present,
                )
                .unwrap();
                assert_eq!(session.entries[session.selected].pid, previous.pid);
            }
        }
        history.transition.begin(
            WindowKey { pid: 1, id: 10 },
            SessionGeneration::INITIAL,
            Instant::now(),
        );
        history.transition.cancel();
        assert!(history.observe_activation(3, finder_window));
        history.order(&mut entries, history.current_focus());
        assert_eq!(entries[0].pid, 3);
    }
}

#[test]
fn closing_finder_then_round_tripping_keeps_its_placeholder_behind_both_windows() {
    let mut history = History::default();
    history.observe(1, Some(10)); // Safari
    history.observe(2, Some(20)); // Slack
    history.observe(3, Some(30)); // Finder
    history.observe(3, None);
    history.prune_windows(&HashSet::from([
        WindowKey { pid: 1, id: 10 },
        WindowKey { pid: 2, id: 20 },
    ]));
    let mut finder = entry(3, 30);
    finder.window_id = None;
    finder.closed = true;
    let mut entries = vec![entry(1, 10), entry(2, 20), finder];
    assert_eq!(
        history.next_window_after_close(3, entries.clone()),
        Some(WindowKey { pid: 2, id: 20 }),
    );
    history.transition.begin(
        WindowKey { pid: 2, id: 20 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    assert!(history.observe_activation(2, Some(20)));
    assert!(history.settle_focus(Some((2, Some(20)))));
    history.order(&mut entries, history.current_focus());
    assert_eq!(
        entries.iter().map(|entry| entry.pid).collect::<Vec<_>>(),
        [2, 1, 3],
    );

    for target in [
        WindowKey { pid: 1, id: 10 },
        WindowKey { pid: 2, id: 20 },
        WindowKey { pid: 1, id: 10 },
        WindowKey { pid: 2, id: 20 },
    ] {
        history
            .transition
            .begin(target, SessionGeneration::INITIAL, Instant::now());
        assert!(history.observe_activation(target.pid, Some(target.id)));
        assert!(!history.observe_activation(3, None));
        assert!(history.settle_focus(Some((target.pid, Some(target.id)))));
        assert_eq!(history.transition.target(), None);
        history.order(&mut entries, history.current_focus());
        assert_eq!(entries[0].pid, target.pid);
        assert_eq!(entries[2].pid, 3);
        let session = Session::new(
            Mode::AllWindows,
            entries.clone(),
            CycleDirection::Forward,
            CurrentEntry::Present,
        )
        .unwrap();
        assert_ne!(session.entries[session.selected].pid, 3);
    }
    assert!(history.observe_activation(3, None)); // A new activation still counts.
    history.order(&mut entries, history.current_focus());
    assert_eq!(entries[0].pid, 3);
}

#[test]
fn final_focus_must_match_the_window_even_after_an_activation_callback() {
    let target = WindowKey { pid: 2, id: 20 };
    for actual in [Some((3, None)), Some((2, Some(21))), None] {
        let mut history = History::default();
        history.observe(1, Some(10));
        history
            .transition
            .begin(target, SessionGeneration::INITIAL, Instant::now());
        assert!(history.observe_activation(target.pid, Some(target.id)));
        assert!(history.transition.confirmed());
        assert!(!history.settle_focus(actual));
        assert_eq!(history.transition.target(), None);
        assert_eq!(history.current_focus(), actual);
        if let Some((pid, window)) = actual {
            let mut entries = vec![entry(1, 10), entry(2, 20), entry(pid, 0)];
            entries[2].window_id = window;
            history.order(&mut entries, actual);
            assert_eq!((entries[0].pid, entries[0].window_id), (pid, window));
        }
    }
}

#[test]
fn final_focus_can_confirm_a_switch_without_an_activation_callback() {
    let mut history = History::default();
    history.observe(1, Some(10));
    history.transition.begin(
        WindowKey { pid: 2, id: 20 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    assert!(history.settle_focus(Some((2, Some(20)))));
    assert_eq!(history.current_focus(), Some((2, Some(20))));
    assert!(history.window_rank(2, 20) > history.window_rank(1, 10));
}

#[test]
fn fullscreen_focus_bounce_after_confirmation_does_not_replace_previous_app() {
    let mut history = History::default();
    history.observe(1, Some(11));
    history.observe(1, Some(10));
    history.observe(2, Some(20));
    history.transition.begin(
        WindowKey { pid: 1, id: 10 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    assert!(!history.observe(2, Some(20)));
    assert_eq!(
        history.transition.target(),
        Some(WindowKey { pid: 1, id: 10 })
    );
    assert!(history.observe_activation(1, Some(10)));
    assert!(!history.observe(1, Some(11)));
    assert!(!history.observe(1, Some(10)));

    let mut entries = vec![entry(1, 10), entry(1, 11), entry(2, 20)];
    for settled in [false, true] {
        if settled {
            assert!(history.settle_focus(Some((1, Some(10)))));
        }
        history.order(&mut entries, Some((1, Some(10))));
        let session = Session::new(
            Mode::AllWindows,
            entries.clone(),
            CycleDirection::Forward,
            CurrentEntry::Present,
        )
        .unwrap();
        assert_eq!(session.entries[session.selected].window_id, Some(20));
    }
    history.transition.begin(
        WindowKey { pid: 1, id: 10 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    history.transition.cancel(); // An explicit mouse click ends the transition guard.
    assert!(history.observe(1, Some(11)));
}

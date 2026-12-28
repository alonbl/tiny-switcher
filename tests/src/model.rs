use super::*;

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
fn close_polling_stops_on_confirmation_or_timeout_even_when_refused() {
    let now = Instant::now();
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(1, 20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.watch_close(0, now);
    session.refresh(vec![entry(1, 10)]);
    assert!(session.awaiting_close(now + Duration::from_secs(1)));
    assert!(!session.awaiting_close(now + Duration::from_secs(2)));
    session.watch_close(0, now);
    session.refresh(vec![entry(1, 20)]);
    assert!(!session.awaiting_close(now));
}

fn entry(pid: i32, id: u32) -> Entry {
    Entry {
        pid,
        window_id: Some(id),
        title: format!("{pid}-{id}"),
        app_name: String::new(),
        minimized: false,
        closed: false,
        fullscreen: None,
    }
}

#[test]
fn close_handoff_uses_window_lru_without_reopening_windowless_apps() {
    let mut history = History::default();
    history.observe(3, Some(30));
    history.observe(2, Some(20));
    history.observe(4, None);
    history.observe(1, Some(10));
    let mut windowless = entry(4, 40);
    windowless.window_id = None;
    let mut minimized = entry(2, 20);
    minimized.minimized = true;
    let mut source = entry(1, 10);
    assert_eq!(
        history.next_window_after_close(1, vec![source.clone(), minimized.clone()]),
        None
    );
    source.window_id = None;
    assert_eq!(
        history.next_window_after_close(1, vec![source.clone(), minimized.clone()]),
        None
    );
    source.closed = true;
    assert_eq!(
        history.next_window_after_close(
            1,
            vec![source.clone(), entry(3, 30), windowless.clone(), minimized],
        ),
        Some(WindowKey { pid: 2, id: 20 }),
    );
    assert_eq!(
        history.next_window_after_close(1, vec![source, windowless]),
        None,
    );
}

#[test]
fn external_focus_beats_unseen_apps_and_window_order() {
    let mut history = History::default();
    history.observe(2, Some(20));
    history.observe(1, Some(10));
    history.observe(3, Some(30));
    let mut entries = vec![entry(0, 1), entry(1, 10), entry(2, 20), entry(3, 30)];
    history.order(&mut entries, Some((3, Some(30))));
    assert_eq!(
        entries.iter().map(|e| e.pid).collect::<Vec<_>>(),
        [3, 1, 2, 0]
    );
    let session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    assert_eq!(session.entries[session.selected].pid, 1);
}

#[test]
fn closing_tiles_preserves_order_selection_and_handles_an_empty_session() {
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(2, 20), entry(3, 30)],
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    assert!(!session.refresh(vec![entry(3, 30), entry(2, 20), entry(1, 10)]));
    assert!(session.refresh(vec![entry(3, 30), entry(2, 20)]));
    assert_eq!(session.entries[session.selected].window_id, Some(20));
    assert!(session.refresh(vec![entry(4, 40), entry(3, 30)]));
    assert_eq!(session.entries[session.selected].window_id, Some(30));
    assert_eq!(session.entries[1].window_id, Some(40));
    assert!(session.refresh(vec![]));
    session.step(CycleDirection::Forward);
    session.step(CycleDirection::Reverse);
    assert_eq!(session.selected, 0);
    assert!(session.entries.is_empty());
}

#[test]
fn losing_the_selected_window_prefers_survivors_over_app_tiles_and_additions() {
    let mut placeholder = entry(2, 20);
    placeholder.window_id = None;
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(2, 20)],
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    session.refresh(vec![entry(1, 10), placeholder.clone(), entry(3, 30)]);
    assert_eq!(session.commit_target().unwrap().window_id, Some(10));
    session.step(CycleDirection::Forward);
    session.refresh(vec![placeholder, entry(3, 30)]);
    assert_eq!(session.commit_target().unwrap().pid, 2);
}

#[test]
fn last_window_close_does_not_reopen_an_app_without_explicit_selection() {
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    let mut placeholder = entry(1, 10);
    placeholder.window_id = None;
    session.refresh(vec![placeholder.clone()]);
    session.refresh(vec![placeholder]);
    assert!(session.commit_target().is_none());
    session.select(0);
    assert_eq!(session.commit_target().unwrap().window_id, None);
}

#[test]
fn simultaneous_discovery_cannot_inherit_a_closed_window_selection() {
    let mut placeholder = entry(2, 20);
    placeholder.window_id = None;
    for initial in [vec![entry(1, 10)], vec![entry(1, 10), placeholder.clone()]] {
        let mut session = Session::new(
            Mode::AllWindows,
            initial,
            CycleDirection::Forward,
            CurrentEntry::Absent,
        )
        .unwrap();
        session.refresh(vec![entry(2, 20)]);
        assert!(session.commit_target().is_none());
        session.select(0);
        assert_eq!(session.commit_target().unwrap().window_id, Some(20));
    }

    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), placeholder, entry(3, 30)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.refresh(vec![entry(2, 20), entry(3, 30)]);
    assert_eq!(session.commit_target().unwrap().window_id, Some(30));
}

#[test]
fn discovery_does_not_turn_a_fallback_highlight_into_a_switch() {
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    let mut placeholder = entry(1, 10);
    placeholder.window_id = None;
    session.refresh(vec![placeholder.clone()]);
    session.refresh(vec![entry(2, 20), placeholder]);
    assert_eq!(session.entries[session.selected].pid, 1);
    assert!(session.commit_target().is_none());

    session.refresh(vec![entry(2, 20)]);
    session.refresh(vec![entry(2, 20), entry(3, 30)]);
    assert!(session.commit_target().is_none());
    session.step(CycleDirection::Forward);
    assert_eq!(session.commit_target().unwrap().pid, 3);
}

#[test]
fn no_op_navigation_does_not_confirm_a_fallback_highlight() {
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    let mut placeholder = entry(1, 10);
    placeholder.window_id = None;
    session.refresh(vec![placeholder.clone()]);
    for direction in [Direction::Left, Direction::Right, Direction::Up] {
        assert!(!session.navigate(direction).unwrap());
        assert!(session.commit_target().is_none());
    }
    let other = Entry {
        pid: 2,
        ..placeholder.clone()
    };
    session.refresh(vec![placeholder, other]);
    session.set_columns(NonZeroUsize::new(2).unwrap());
    assert!(session.commit_target().is_none());
    for direction in [Direction::Down, Direction::Up] {
        assert!(!session.navigate(direction).unwrap());
        assert!(session.commit_target().is_none());
    }
    session.set_columns(NonZeroUsize::MIN);
    assert!(session.navigate(Direction::Down).unwrap());
    assert_eq!(session.commit_target().unwrap().pid, 2);
}

#[test]
fn arrows_follow_grid_rows_and_wrap_across_partial_edges() {
    let mut session = Session::new(
        Mode::AllWindows,
        (1..=8).map(|id| entry(1, id)).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.set_columns(NonZeroUsize::new(3).unwrap());
    for (direction, expected) in [
        (Direction::Left, 7),
        (Direction::Right, 0),
        (Direction::Down, 3),
        (Direction::Down, 6),
        (Direction::Down, 0),
        (Direction::Right, 1),
        (Direction::Right, 2),
        (Direction::Right, 3),
        (Direction::Left, 2),
        (Direction::Up, 7),
    ] {
        assert!(session.navigate(direction).unwrap());
        assert_eq!(session.selected, expected);
    }
    session.refresh(vec![entry(1, 1)]);
    for direction in [
        Direction::Left,
        Direction::Right,
        Direction::Up,
        Direction::Down,
    ] {
        assert!(!session.navigate(direction).unwrap());
        assert_eq!(session.selected, 0);
    }
    session.refresh(vec![]);
    assert!(!session.navigate(Direction::Down).unwrap());
}

#[test]
fn early_arrow_input_waits_for_layout_in_order_and_has_a_queue_limit() {
    let mut session = Session::new(
        Mode::AllWindows,
        (1..=8).map(|id| entry(1, id)).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    assert!(session.navigate(Direction::Right).unwrap());
    assert!(!session.defer_commit(CommitIntent::Release));
    for direction in [Direction::Down, Direction::Left] {
        assert!(!session.navigate(direction).unwrap());
    }
    assert_eq!(session.selected, 1);
    assert_eq!(
        session.set_columns(NonZeroUsize::new(3).unwrap()),
        LayoutUpdate::SelectionChanged
    );
    assert_eq!(session.selected, 3);
    assert_eq!(
        session.set_columns(NonZeroUsize::new(2).unwrap()),
        LayoutUpdate::Unchanged
    );
    session.navigate(Direction::Down).unwrap();
    assert_eq!(session.selected, 5);

    let mut waiting = Session::new(
        Mode::AllWindows,
        vec![entry(1, 1)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    for _ in 0..128 {
        waiting.navigate(Direction::Down).unwrap();
    }
    assert!(waiting.navigate(Direction::Down).is_err());
}

#[test]
fn layout_completes_a_deferred_commit_once_and_clears_its_deadline() {
    let mut session = Session::new(
        Mode::AllWindows,
        (1..=8).map(|id| entry(1, id)).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    let deadline = session.layout_deadline.unwrap();
    assert!(!session.layout_timed_out(deadline - Duration::from_nanos(1)));
    assert!(session.layout_timed_out(deadline));
    session.navigate(Direction::Down).unwrap();
    session.navigate(Direction::Left).unwrap();
    assert!(session.defer_commit(CommitIntent::Release));
    assert_eq!(
        session.set_columns(NonZeroUsize::new(3).unwrap()),
        LayoutUpdate::Commit(CommitIntent::Release)
    );
    assert_eq!(session.selected, 2);
    assert!(!session.layout_timed_out(deadline + Duration::from_secs(1)));
    assert!(!session.defer_commit(CommitIntent::Release));
    assert_eq!(
        session.set_columns(NonZeroUsize::new(3).unwrap()),
        LayoutUpdate::Unchanged
    );
    assert!(session.navigate(Direction::Right).unwrap());
}

#[test]
fn discovery_replaces_the_selected_app_placeholder_without_switching_to_another_app() {
    let mut placeholder = entry(2, 20);
    placeholder.window_id = None;
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), placeholder, entry(3, 30)],
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    assert!(session.refresh(vec![entry(2, 21), entry(3, 30), entry(2, 20), entry(1, 10)]));
    assert_eq!(session.entries[session.selected], entry(2, 21));
    assert_eq!(
        session.entries,
        [entry(1, 10), entry(2, 21), entry(3, 30), entry(2, 20)]
    );
    session.step(CycleDirection::Forward);
    assert!(session.refresh(vec![
        entry(2, 22),
        entry(2, 20),
        entry(1, 10),
        entry(2, 21),
        entry(3, 30)
    ]));
    assert_eq!(session.entries[session.selected], entry(3, 30));
    assert_eq!(
        session.entries,
        [
            entry(1, 10),
            entry(2, 21),
            entry(3, 30),
            entry(2, 20),
            entry(2, 22)
        ]
    );
    session.step(CycleDirection::Forward);
    assert_eq!(session.entries[session.selected], entry(2, 20));
}

#[test]
fn windows_have_independent_recency_and_frozen_session_order() {
    let mut history = History::default();
    history.observe(1, Some(10));
    history.observe(1, Some(11));
    history.observe(1, Some(12));
    let mut entries = vec![entry(1, 10), entry(1, 12), entry(1, 11)];
    history.order(&mut entries, Some((1, Some(12))));
    let mut session = Session::new(
        Mode::AppWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    history.observe(1, Some(10));
    assert_eq!(session.entries[session.selected].window_id, Some(11));
    session.step(CycleDirection::Forward);
    assert_eq!(session.entries[session.selected].window_id, Some(10));
    session.step(CycleDirection::Forward);
    assert_eq!(session.entries[session.selected].window_id, Some(12));
    session.step(CycleDirection::Reverse);
    assert_eq!(session.entries[session.selected].window_id, Some(10));
}

#[test]
fn empty_single_reverse_and_pid_reuse() {
    assert!(
        Session::new(
            Mode::AllWindows,
            vec![],
            CycleDirection::Forward,
            CurrentEntry::Absent
        )
        .is_none()
    );
    assert_eq!(
        Session::new(
            Mode::AllWindows,
            vec![entry(1, 1)],
            CycleDirection::Reverse,
            CurrentEntry::Present
        )
        .unwrap()
        .selected,
        0
    );
    assert_eq!(
        Session::new(
            Mode::AllWindows,
            vec![entry(1, 1), entry(2, 2), entry(3, 3)],
            CycleDirection::Reverse,
            CurrentEntry::Present
        )
        .unwrap()
        .selected,
        2
    );
    let mut history = History::default();
    history.observe(1, Some(1));
    assert_eq!(history.forget(1), None);
    assert_eq!(history.window_rank(1, 1), 0);
}

#[test]
fn missing_current_target_does_not_skip_most_recent() {
    let session = Session::new(
        Mode::AllWindows,
        vec![entry(2, 2), entry(3, 3)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    assert_eq!(session.selected, 0);
}

#[test]
fn global_switching_interleaves_windows_of_the_same_app_by_focus() {
    let mut history = History::default();
    history.observe(1, Some(10));
    history.observe(2, Some(20));
    history.observe(1, Some(11));
    let mut entries = vec![entry(1, 10), entry(1, 11), entry(2, 20)];
    history.order(&mut entries, Some((1, Some(11))));
    assert_eq!(
        entries.iter().map(|e| e.window_id).collect::<Vec<_>>(),
        [Some(11), Some(20), Some(10)]
    );
    let mut session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    assert_eq!(session.entries[session.selected].window_id, Some(20));
    history.observe(1, Some(10));
    session.step(CycleDirection::Forward);
    assert_eq!(session.entries[session.selected].window_id, Some(10));
    session.step(CycleDirection::Forward);
    assert_eq!(session.entries[session.selected].window_id, Some(11));
}

#[test]
fn global_switching_retains_windowless_apps_without_promoting_sibling_windows() {
    let mut history = History::default();
    history.observe(1, Some(10));
    history.observe(2, None);
    history.observe(1, Some(11));
    let mut windowless = entry(2, 0);
    windowless.window_id = None;
    let mut entries = vec![entry(1, 10), windowless, entry(1, 11)];
    history.order(&mut entries, Some((1, Some(11))));
    assert_eq!(
        entries
            .iter()
            .map(|e| (e.pid, e.window_id))
            .collect::<Vec<_>>(),
        [(1, Some(11)), (2, None), (1, Some(10))]
    );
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
        [2, 3, 1],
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

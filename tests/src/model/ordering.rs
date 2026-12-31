use super::*;

#[test]
fn newly_windowless_apps_follow_previous_closures_until_reactivated() {
    let mut history = History::default();
    let mut entries = [entry(1, 10), entry(2, 20), entry(3, 30)];
    for app in &mut entries[..2] {
        history.observe(app.pid, app.window_id);
        history.forget_window(WindowKey {
            pid: app.pid,
            id: app.window_id.take().unwrap(),
        });
    }
    history.order(&mut entries, history.current_focus());
    assert_eq!(entries.each_ref().map(|app| app.pid), [3, 1, 2]);
    history.observe(1, None);
    history.order(&mut entries, history.current_focus());
    assert_eq!(entries.each_ref().map(|app| app.pid), [1, 3, 2]);
}

#[test]
fn resolving_loading_focus_does_not_promote_unfocused_siblings() {
    for wake in [false, true] {
        let mut history = History::default();
        history.observe(1, Some(10));
        history.observe_loading(2);
        history.reconcile_window_ranks(
            |pid| [20, 21].into_iter().map(move |id| WindowKey { pid, id }),
            |_| false,
        );
        if wake {
            history.settle_focus(None);
        }
        history.observe_activation(2, Some(20));
        let mut entries = [entry(2, 21), entry(2, 20), entry(1, 10)];
        history.order(&mut entries, history.current_focus());
        assert_eq!(entries.map(|entry| entry.window_id.unwrap()), [20, 10, 21]);
    }
}

#[test]
fn foreground_app_without_ax_focus_round_trips_without_inventing_window_focus() {
    let mut history = History::default();
    let key = WindowKey { pid: 2, id: 20 };
    history.observe(1, Some(10));
    history
        .transition
        .begin(key, SessionGeneration::INITIAL, Instant::now());
    history.observe_representative(WindowKey { pid: 2, id: 21 });
    assert_eq!(history.current_window(1), Some(10));
    history.observe_representative(key);
    assert_eq!(history.current_entry(2), Some(20));
    assert_eq!(history.current_focus(), Some((2, None)));
    assert_eq!(history.window_rank(2, 20), 0);
    assert!(!history.settle_focus(Some((2, None))));
    history.observe(3, Some(30));
    let mut entries = vec![entry(1, 10), entry(2, 20), entry(3, 30)];
    history.order(&mut entries, history.current_focus());
    assert_eq!(entries[1].pid, 2);
    history.forget_window(key);
    history.order(&mut entries, history.current_focus());
    assert_eq!(entries[1].pid, 1);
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
        Some(WindowKey { pid: 2, id: 20 })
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

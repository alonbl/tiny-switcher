use super::*;

#[test]
fn returning_from_app_windows_steps_from_the_saved_all_windows_position() {
    for (direction, expected) in [(CycleDirection::Forward, 30), (CycleDirection::Reverse, 10)] {
        for closed in [false, true] {
            let mut entries = vec![entry(1, 10), entry(2, 20), entry(3, 30), entry(2, 40)];
            let mut all = Session::new(
                Mode::AllWindows,
                entries.clone(),
                CycleDirection::Forward,
                CurrentEntry::Present,
            )
            .unwrap();
            let mut scoped = all.highlighted_app(CycleDirection::Forward).unwrap();
            assert_eq!(scoped.highlight_identity(), Some((2, Some(40))));
            if closed {
                entries.remove(1);
            }
            entries.push(entry(4, 50));
            let restored = scoped
                .resume_all_windows(direction, || entries.iter().rev().cloned().collect())
                .unwrap();
            assert_eq!(restored.entries, entries);
            assert_eq!(restored.commit_target().unwrap().window_id, Some(expected));
        }
    }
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
    assert!(session.commit_target().is_none());
    session.select(0);
    assert_eq!(session.commit_target().unwrap().window_id, Some(10));
    session.watch_close(0, now);
    session.refresh(vec![entry(1, 20)]);
    assert!(!session.awaiting_close(now));
}

#[test]
fn retrying_a_timed_out_close_waits_for_the_new_request() {
    let now = Instant::now();
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(1, 20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.watch_close(0, now);
    let later = now + Duration::from_secs(3);
    assert!(!session.awaiting_close(later));
    session.watch_close(0, later);
    assert!(session.defer_release_for_close(later));
    assert!(!session.release_ready());
    session.refresh(vec![entry(1, 20)]);
    assert!(session.release_ready());
    assert_eq!(session.commit_target().unwrap().window_id, Some(20));
}

#[test]
fn late_close_confirmation_restores_a_surviving_window_before_release() {
    let now = Instant::now();
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(1, 20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.watch_close(0, now);
    assert!(!session.awaiting_close(now + Duration::from_secs(2)));
    assert!(session.commit_target().is_none());
    session.refresh(vec![entry(1, 20)]);
    assert_eq!(session.commit_target().unwrap().window_id, Some(20));
}

#[test]
fn an_expired_close_cannot_inherit_a_later_removed_selection() {
    let now = Instant::now();
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(1, 20), entry(1, 30)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.watch_close(1, now);
    let later = now + Duration::from_secs(1);
    session.watch_close(0, later);
    assert!(session.defer_release_for_close(later));
    assert!(session.awaiting_close(now + Duration::from_secs(2)));
    session.refresh(vec![entry(1, 20), entry(1, 30)]);
    assert!(session.release_ready());
    assert_eq!(session.commit_target().unwrap().window_id, Some(30));
    session.select(0);
    assert_eq!(session.commit_target().unwrap().window_id, Some(20));
}

#[test]
fn repeated_closes_and_releases_cannot_extend_the_original_release_deadline() {
    let now = Instant::now();
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(1, 20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    )
    .unwrap();
    session.watch_close(0, now);
    assert!(session.defer_release_for_close(now));
    let later = now + Duration::from_secs(1);
    assert!(session.defer_release_for_close(later));
    session.watch_close(0, later);
    session.watch_close(1, later);
    session.refresh(vec![entry(1, 20)]);
    assert!(!session.release_ready());
    assert!(session.awaiting_close(now + Duration::from_secs(2)));
    assert!(session.release_ready());
    assert!(session.commit_target().is_none());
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
    assert_eq!(session.entries.last(), Some(&placeholder));
    session.step(CycleDirection::Reverse);
    session.refresh(vec![placeholder, entry(3, 30)]);
    assert_eq!(session.commit_target().unwrap().pid, 2);
}

#[test]
fn closing_the_last_tile_wraps_to_the_first_surviving_window() {
    let mut session = Session::new(
        Mode::AllWindows,
        vec![entry(1, 10), entry(2, 20), entry(3, 30)],
        CycleDirection::Reverse,
        CurrentEntry::Present,
    )
    .unwrap();
    let now = Instant::now();
    session.watch_close(2, now);
    assert!(session.defer_release_for_close(now));
    let mut app = entry(3, 30);
    app.window_id = None;
    session.refresh(vec![app.clone(), entry(2, 20), entry(1, 10)]);
    assert!(session.release_ready());
    assert_eq!(session.commit_target(), Some(&entry(1, 10)));
    assert_eq!(session.entries.last(), Some(&app));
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

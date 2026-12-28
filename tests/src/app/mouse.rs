use super::*;

#[test]
fn command_release_after_tile_close_retires_the_overlay_and_dispatches_the_surviving_selection() {
    for remaining in [vec![10, 20], vec![10], vec![]] {
        let (_directory, _events, mut app) = fixture();
        app.ui
            .begin_session(app.switching.session().unwrap(), Instant::now())
            .unwrap();
        let generation = app.ui.generation();
        // No real windows are touched: native requests reach an empty tracker.
        let close = app
            .mouse_action(ui::MouseAction {
                command: ui::MouseCommand::Close,
                generation,
                pid: 42,
                window_id: Some(20),
                sequence: input::next_sequence().unwrap(),
            })
            .unwrap_err();
        assert!(close.to_string().contains("Selected window 20 has closed"));
        assert!(app.ui.accepts(generation));
        let expected = remaining.last().copied();
        app.switching
            .session_mut()
            .unwrap()
            .refresh(remaining.into_iter().map(entry).collect());
        let result = app.action(Action::Commit);
        if let Some(id) = expected {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains(&format!("Selected window {id} has closed"))
            );
        } else {
            result.unwrap();
        }
        assert!(app.switching.session().is_none());
        assert!(!app.ui.accepts(generation));
        app.action(Action::Commit).unwrap();
    }
}

#[test]
fn unresolved_window_server_candidate_blocks_a_stale_quit() {
    let (_directory, _events, mut app) = fixture();
    let pid = i32::MAX;
    app.tracker.fixture_windowless(pid, None);
    let entries = candidates::collect(&app.tracker, Mode::AllWindows, None);
    assert!(entries[0].closed);
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.switching.overlay_revision = app.tracker.revision();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    app.tracker.fixture_windowless(pid, Some(42));
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Close,
        generation: app.ui.generation(),
        pid,
        window_id: None,
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    let session = app.switching.session_mut().unwrap();
    assert!(!session.entries[0].closed);
    assert!(!session.awaiting_close(Instant::now()));
}

#[test]
fn stale_app_close_is_ignored_after_windows_are_discovered() {
    let (_directory, _events, mut app) = fixture();
    let pid = std::process::id() as i32;
    app.tracker.fixture_initializing();
    let entries = candidates::collect(&app.tracker, Mode::AllWindows, None);
    assert_eq!(entries[0].window_id, None);
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.tracker.fixture_windows();
    app.switching.overlay_revision = u64::MAX;
    app.switching.overlay_refresh = Instant::now() + OVERLAY_REFRESH;
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Close,
        generation,
        pid,
        window_id: None,
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    assert!(app.ui.accepts(generation));
    let session = app.switching.session_mut().unwrap();
    assert!(!session.awaiting_close(Instant::now()));
    assert_eq!(session.entries.len(), 2);
    assert!(
        session
            .entries
            .iter()
            .all(|entry| entry.window_id.is_some())
    );
}

#[test]
fn stale_click_does_not_commit_a_surviving_window_or_discard_input() {
    let (_directory, _events, mut app) = fixture();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let mut entries = candidates::collect(&app.tracker, Mode::AllWindows, None);
    entries.push(Entry { pid, ..entry(99) });
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    ));
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.switching.overlay_revision = u64::MAX;
    app.switching.overlay_refresh = Instant::now() + OVERLAY_REFRESH;
    app.switching
        .pending_actions
        .push_back(Input::new(Action::Navigate(Direction::Down)).unwrap());
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Select,
        generation,
        pid,
        window_id: Some(99),
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    assert!(app.ui.accepts(generation));
    assert_eq!(app.switching.pending_actions.len(), 1);
    let session = app.switching.session().unwrap();
    assert_eq!(session.entries.len(), 2);
    assert_eq!(session.selected, 0);
}

#[test]
fn mouse_selection_retires_only_older_input_and_commits_the_clicked_target() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let click = input::next_sequence().unwrap();
    let newer = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.apply_input(newer).unwrap();
    for (generation, id) in [(generation.next().unwrap(), 10), (generation, 99)] {
        app.mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation,
            pid: 42,
            window_id: Some(id),
            sequence: click,
        })
        .unwrap();
        assert_eq!(app.switching.pending_actions.len(), 2);
        assert!(app.switching.session().is_some());
    }
    let error = app
        .mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation,
            pid: 42,
            window_id: Some(10),
            sequence: click,
        })
        .unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(app.switching.session().is_none());
    assert!(!app.ui.accepts(generation));
    assert_eq!(app.switching.pending_actions.len(), 1);
    assert_eq!(
        app.switching.pending_actions.front().unwrap().sequence,
        newer.sequence
    );

    // Replay without querying or focusing the real desktop.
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
    assert_eq!(app.switching.session().unwrap().selected, 1);
    assert!(app.switching.pending_actions.is_empty());
}

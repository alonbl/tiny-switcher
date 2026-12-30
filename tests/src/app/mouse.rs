use super::*;

#[test]
fn tile_selection_waits_for_mouse_up_without_losing_the_clicked_target() {
    for cancel in [false, true] {
        let (_directory, _events, mut app) = fixture();
        let now = Instant::now();
        app.ui
            .begin_session(app.switching.session().unwrap(), now)
            .unwrap();
        app.layout(app.ui.generation(), NonZeroUsize::MIN, now)
            .unwrap();
        app.switching
            .pointer_down(input::next_sequence().unwrap(), 100, 37, now, None)
            .unwrap();
        let action = ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation: app.ui.generation(),
            pid: 42,
            window_id: Some(10),
            event_number: 37,
            mouse_down_ns: Some(20_000_100),
            sequence: input::next_sequence().unwrap(),
        };
        assert!(app.switching.wait_for_mouse_up(action, || true).is_none());
        app.switching.mouse_dispatched(20_000_100, 37);
        app.switching
            .left_down(input::next_sequence().unwrap(), 200, now)
            .unwrap();
        app.switching.mouse_dispatched(200, 0);
        app.action(Action::Commit).unwrap();
        assert!(
            !app.check_gesture_timeout(now + Duration::from_secs(3))
                .unwrap()
        );
        assert!(!app.switching.expire_click(now + Duration::from_millis(150)));
        assert!(app.switching.released_selection(|| true).is_none());
        if cancel {
            app.action(Action::Cancel).unwrap();
        } else {
            let selected = app.switching.released_selection(|| false).unwrap();
            let error = app.mouse_action(selected).unwrap_err();
            assert!(error.to_string().contains("Selected window 10 has closed"));
        }
        assert!(app.switching.released_selection(|| false).is_none());
        assert!(app.switching.session().is_none());
    }
}

#[test]
fn stale_first_tile_does_not_strand_a_second_panel_click() {
    for second_tile in [true, false] {
        let (_directory, _events, mut app) = fixture();
        let now = Instant::now();
        app.switching.session_mut().unwrap().entries.push(entry(99));
        app.ui
            .begin_session(app.switching.session().unwrap(), now)
            .unwrap();
        let generation = app.ui.generation();
        app.layout(generation, NonZeroUsize::MIN, now).unwrap();
        app.switching.set_panel_frame([0., 0., 300., 200.], 50);
        for (timestamp, number, id) in [(100, 37, 99), (200, 38, 10)] {
            app.switching
                .pointer_down(
                    input::next_sequence().unwrap(),
                    timestamp,
                    number,
                    now,
                    Some(core_graphics::geometry::CGPoint::new(50., 10.)),
                )
                .unwrap();
            app.switching.layout_checked(timestamp);
            if number == 37 || second_tile {
                let action = ui::MouseAction {
                    command: ui::MouseCommand::Select,
                    generation,
                    pid: 42,
                    window_id: Some(id),
                    event_number: number,
                    mouse_down_ns: Some(timestamp),
                    sequence: input::next_sequence().unwrap(),
                };
                assert!(app.switching.wait_for_mouse_up(action, || true).is_none());
            }
            app.switching.mouse_dispatched(timestamp, number);
        }
        app.switching.session_mut().unwrap().entries.pop();
        let first = app.switching.released_selection(|| false).unwrap();
        assert_eq!(first.window_id, Some(99));
        app.mouse_action(first).unwrap();
        if second_tile {
            let second = app.switching.released_selection(|| false).unwrap();
            let error = app.mouse_action(second).unwrap_err();
            assert!(error.to_string().contains("Selected window 10 has closed"));
            assert!(app.switching.session().is_none());
        } else {
            app.action(Action::Navigate(Direction::Right)).unwrap();
            assert!(app.switching.pending_actions.is_empty());
            assert_eq!(app.switching.session().unwrap().selected, 0);
        }
        assert!(
            !app.check_gesture_timeout(now + Duration::from_secs(3))
                .unwrap()
        );
    }
}

#[test]
fn release_waits_for_the_clicked_tile_but_not_indefinitely() {
    for delivered in [true, false] {
        let (_directory, _events, mut app) = fixture();
        let now = Instant::now();
        app.ui
            .begin_session(app.switching.session().unwrap(), now)
            .unwrap();
        app.switching
            .left_down(input::next_sequence().unwrap(), 100, now)
            .unwrap();
        app.action(Action::Commit).unwrap();
        app.drain_actions().unwrap();
        assert!(app.switching.session().is_some());
        if delivered {
            let error = app
                .mouse_action(ui::MouseAction {
                    command: ui::MouseCommand::Select,
                    generation: app.ui.generation(),
                    pid: 42,
                    window_id: Some(10),
                    event_number: 0,
                    mouse_down_ns: Some(100),
                    sequence: input::next_sequence().unwrap(),
                })
                .unwrap_err();
            assert!(error.to_string().contains("Selected window 10 has closed"));
        } else {
            assert!(app.switching.expire_click(now + Duration::from_secs(1)));
        }
        app.drain_actions().unwrap();
        assert!(app.switching.session().is_none());
        assert!(app.switching.pending_actions.is_empty());
    }
}

#[test]
fn first_replacement_frame_distinguishes_outside_clicks_from_delayed_tile_actions() {
    for (x, presented_ns, outside) in [(-500., 90, true), (50., 90, false), (50., 110, true)] {
        let (_directory, _events, mut app) = fixture();
        let now = Instant::now();
        let session = app.switching.session().unwrap();
        app.ui.begin_session(session, now).unwrap();
        app.ui
            .reveal(session, now + Duration::from_secs(1), true)
            .unwrap();
        app.ui.start_replacement().unwrap();
        assert!(app.ui.visible());
        app.switching
            .pointer_down(
                input::next_sequence().unwrap(),
                100,
                0,
                now,
                Some(core_graphics::geometry::CGPoint::new(x, 10.)),
            )
            .unwrap();
        app.action(Action::Commit).unwrap();
        assert!(!app.switching.expire_click(now + Duration::from_millis(100)));
        app.switching
            .set_panel_frame([0., 0., 300., 200.], presented_ns);
        app.switching.set_panel_frame([-600., 0., 0., 200.], 120);
        app.switching.layout_checked(100);
        assert_eq!(
            app.switching.expire_click(now + Duration::from_millis(110)),
            outside
        );
    }
}

#[test]
fn relocated_panel_uses_the_frame_at_mouse_down_even_when_layout_arrives_late() {
    for moved_at in [90, 110] {
        let (_directory, _events, mut app) = fixture();
        let now = Instant::now();
        app.switching.set_panel_frame([-500., 0., 0., 300.], 50);
        app.switching
            .pointer_down(
                input::next_sequence().unwrap(),
                100,
                0,
                now,
                Some(core_graphics::geometry::CGPoint::new(50., 10.)),
            )
            .unwrap();
        app.action(Action::Commit).unwrap();
        app.switching.layout_checked(99);
        assert!(!app.switching.expire_click(now + Duration::from_millis(100)));
        app.switching
            .set_panel_frame([0., 0., 300., 200.], moved_at);
        app.switching.layout_checked(100);
        assert_eq!(
            app.switching.expire_click(now + Duration::from_millis(110)),
            moved_at > 100
        );
    }
}

#[test]
fn panel_click_waits_for_appkit_and_never_commits_a_stale_highlight() {
    for delivered in [true, false] {
        let (_directory, _events, mut app) = fixture();
        let now = Instant::now();
        app.ui
            .begin_session(app.switching.session().unwrap(), now)
            .unwrap();
        app.switching
            .session_mut()
            .unwrap()
            .set_columns(NonZeroUsize::MIN);
        app.switching.set_panel_frame([-500., 0., 0., 300.], 90);
        app.switching
            .pointer_down(
                input::next_sequence().unwrap(),
                100,
                0,
                now,
                Some(core_graphics::geometry::CGPoint::new(-50., 10.)),
            )
            .unwrap();
        app.action(Action::Commit).unwrap();
        app.switching.layout_checked(100);
        assert!(!app.switching.expire_click(now + Duration::from_millis(200)));
        if delivered {
            let error = app
                .mouse_action(ui::MouseAction {
                    command: ui::MouseCommand::Select,
                    generation: app.ui.generation(),
                    pid: 42,
                    window_id: Some(10),
                    event_number: 0,
                    mouse_down_ns: Some(100),
                    sequence: input::next_sequence().unwrap(),
                })
                .unwrap_err();
            assert!(error.to_string().contains("Selected window 10 has closed"));
        } else {
            assert!(
                app.check_gesture_timeout(now + Duration::from_secs(2))
                    .unwrap()
            );
        }
        app.drain_actions().unwrap();
        assert!(app.switching.session().is_none());
        assert!(app.switching.pending_actions.is_empty());
    }
}

#[test]
fn outside_click_and_deferred_arrow_do_not_discard_a_new_tile_selection() {
    let (_directory, _events, mut app) = fixture();
    let now = Instant::now();
    app.ui
        .begin_session(app.switching.session().unwrap(), now)
        .unwrap();
    app.switching
        .left_down(input::next_sequence().unwrap(), 100, now)
        .unwrap();
    app.action(Action::Navigate(Direction::Right)).unwrap();
    app.switching
        .left_down(
            input::next_sequence().unwrap(),
            200,
            now + Duration::from_millis(70),
        )
        .unwrap();
    assert!(!app.switching.expire_click(now + Duration::from_millis(90)));
    let error = app
        .mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation: app.ui.generation(),
            pid: 42,
            window_id: Some(10),
            event_number: 0,
            mouse_down_ns: Some(200),
            sequence: input::next_sequence().unwrap(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn repeated_outside_clicks_cannot_defer_release_indefinitely() {
    let (_directory, _events, mut app) = fixture();
    let first = input::next_sequence().unwrap();
    app.switching
        .session_mut()
        .unwrap()
        .set_columns(NonZeroUsize::MIN);
    let mut release = Input::new(Action::Commit).unwrap();
    let now = release.pressed_at;
    // Polled hotkey releases carry the original shortcut's press time.
    release.pressed_at -= Duration::from_secs(3);
    app.switching.left_down(first, 1, now).unwrap();
    app.apply_input_at(release, now).unwrap();
    assert!(!app.check_gesture_timeout(now).unwrap());
    for i in 1..=40 {
        let at = now + Duration::from_millis(i * 50);
        app.switching
            .left_down(input::next_sequence().unwrap(), i + 1, at)
            .unwrap();
        assert!(!app.switching.expire_click(at));
    }
    assert!(
        app.check_gesture_timeout(now + Duration::from_secs(2))
            .unwrap()
    );
    assert!(app.switching.session().is_none());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn rapid_close_clicks_are_dispatched_in_ui_response_order() {
    let (_directory, _events, mut app) = fixture();
    let now = Instant::now();
    app.ui
        .begin_session(app.switching.session().unwrap(), now)
        .unwrap();
    for timestamp in [100, 200] {
        app.switching
            .left_down(
                input::next_sequence().unwrap(),
                timestamp,
                now + Duration::from_millis(timestamp),
            )
            .unwrap();
    }
    for (timestamp, id) in [(100, 10), (200, 20)] {
        let error = app
            .mouse_action(ui::MouseAction {
                command: ui::MouseCommand::Close,
                generation: app.ui.generation(),
                pid: 42,
                window_id: Some(id),
                event_number: 0,
                mouse_down_ns: Some(timestamp),
                sequence: input::next_sequence().unwrap(),
            })
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("Selected window {id} has closed"))
        );
    }
}

#[test]
fn release_waiting_for_close_publishes_other_inventory_changes() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let session = app.switching.session_mut().unwrap();
    app.ui
        .reveal(session, Instant::now() + Duration::from_secs(1), true)
        .unwrap();
    expect_selection(&app, &events, 20);
    let session = app.switching.session_mut().unwrap();
    session.watch_close(session.selected, Instant::now());
    let pid = std::process::id() as i32;
    app.tracker.apps.get_mut(&pid).unwrap().info.name = "Renamed".into();
    app.switching.overlay_revision = u64::MAX;
    app.action(Action::Commit).unwrap();
    assert!(app.switching.session().unwrap().is_committing());
    expect_selection(&app, &events, 20);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn release_after_close_waits_for_confirmation_before_selecting_a_survivor() {
    for window_id in [Some(20), None] {
        let (_directory, _events, mut app) = fixture();
        let now = Instant::now();
        let session = app.switching.session_mut().unwrap();
        session.entries[1].window_id = window_id;
        session.entries[1].closed = window_id.is_none();
        session.entries[1].pid = 43;
        session.watch_close(1, now);
        app.ui.begin_session(session, now).unwrap();
        app.action(Action::Commit).unwrap();
        let session = app.switching.session_mut().unwrap();
        assert!(session.is_committing());
        assert!(!session.release_ready());
        session.refresh(vec![entry(10)]);
        assert!(session.release_ready());
        let error = app.action(Action::Commit).unwrap_err();
        assert!(error.to_string().contains("Selected window 10 has closed"));
        assert!(app.switching.session().is_none());
    }
}

#[test]
fn confirmed_close_waits_for_an_in_flight_panel_selection() {
    let (_directory, _events, mut app) = fixture();
    let now = Instant::now();
    let session = app.switching.session_mut().unwrap();
    session.entries.push(entry(30));
    session.watch_close(1, now);
    app.ui.begin_session(session, now).unwrap();
    app.action(Action::Commit).unwrap();
    app.switching.set_panel_frame([0., 0., 300., 200.], 90);
    app.switching
        .pointer_down(
            input::next_sequence().unwrap(),
            100,
            0,
            now,
            Some(core_graphics::geometry::CGPoint::new(20., 10.)),
        )
        .unwrap();
    app.switching
        .session_mut()
        .unwrap()
        .refresh(vec![entry(10), entry(30)]);
    app.refresh_overlay(now + Duration::from_millis(500))
        .unwrap();
    assert_eq!(
        app.switching
            .session()
            .unwrap()
            .commit_target()
            .unwrap()
            .window_id,
        Some(30)
    );
    let error = app
        .mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation: app.ui.generation(),
            pid: 42,
            window_id: Some(10),
            event_number: 0,
            mouse_down_ns: Some(100),
            sequence: input::next_sequence().unwrap(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
}

#[test]
fn deferred_close_completes_before_a_new_gesture_with_an_outside_click() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let now = Instant::now();
    let session = app.switching.session_mut().unwrap();
    session.watch_close(session.selected, now);
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let generation = app.ui.generation();
    app.switching
        .left_down(input::next_sequence().unwrap(), 300, now)
        .unwrap();
    app.refresh_overlay(now + Duration::from_secs(3)).unwrap();
    assert!(!app.ui.accepts(generation));
    assert!(app.switching.session().is_some());
    assert!(!app.switching.session().unwrap().is_committing());
    assert!(app.switching.pending_actions.is_empty());
    app.action(Action::Cancel).unwrap();
}

#[test]
fn unconfirmed_close_dismisses_on_timeout_without_refocusing_the_target() {
    let (_directory, _events, mut app) = fixture();
    let now = Instant::now();
    let session = app.switching.session_mut().unwrap();
    session.watch_close(1, now);
    session.watch_close(0, now);
    app.ui.begin_session(session, now).unwrap();
    app.action(Action::Commit).unwrap();
    assert!(app.switching.session().unwrap().is_committing());
    app.refresh_overlay(now + Duration::from_secs(3)).unwrap();
    assert!(app.switching.session().is_none());
}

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
                event_number: 0,
                mouse_down_ns: None,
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
        event_number: 0,
        mouse_down_ns: None,
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    let session = app.switching.session_mut().unwrap();
    assert!(!session.entries[0].closed);
    assert!(!session.awaiting_close(Instant::now()));

    // A fresh click on the unresolved tile reaches the normal quit path.
    // This fixture PID cannot identify a real macOS process.
    let error = app
        .mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Quit,
            generation: app.ui.generation(),
            pid,
            window_id: None,
            event_number: 0,
            mouse_down_ns: None,
            sequence: input::next_sequence().unwrap(),
        })
        .unwrap_err();
    assert_eq!(error.to_string(), format!("Application {pid} has exited"));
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
        command: ui::MouseCommand::Quit,
        generation,
        pid,
        window_id: None,
        event_number: 0,
        mouse_down_ns: None,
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
        event_number: 0,
        mouse_down_ns: None,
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
fn stale_click_preserves_the_highlight_and_queued_return() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let pid = std::process::id() as i32;
    let now = Instant::now();
    app.switching
        .left_down(input::next_sequence().unwrap(), 100, now)
        .unwrap();
    let confirm = Input::new(Action::Confirm).unwrap();
    app.apply_input(confirm).unwrap();
    app.tracker
        .fixture_close_window(crate::model::WindowKey { pid, id: 10 });
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Select,
        generation: app.ui.generation(),
        pid,
        window_id: Some(10),
        event_number: 0,
        mouse_down_ns: Some(100),
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    assert_eq!(
        app.switching.session().unwrap().highlight_identity(),
        Some((pid, Some(20)))
    );
    assert_eq!(
        app.switching.pending_actions.front().unwrap().sequence,
        confirm.sequence
    );
    assert!(!confirm.is_cancelled());
    app.action(Action::Cancel).unwrap();
}

#[test]
fn later_return_does_not_freeze_a_replayed_release_waiting_for_close() {
    let (_directory, events, mut app) = make_fixture(true);
    let cycle = Action::Cycle(Mode::AllWindows, CycleDirection::Forward);
    app.action(cycle).unwrap();
    expect_layout(&mut app, &events);
    let now = Instant::now();
    app.switching.session_mut().unwrap().watch_close(0, now);
    app.switching
        .left_down(input::next_sequence().unwrap(), 100, now)
        .unwrap();
    for action in [Action::Commit, cycle, Action::Confirm] {
        app.action(action).unwrap();
    }
    let pid = std::process::id() as i32;
    app.tracker
        .fixture_close_window(crate::model::WindowKey { pid, id: 20 });
    assert!(app.switching.expire_click(now + Duration::from_millis(200)));
    app.drain_actions().unwrap();
    let session = app.switching.session().unwrap();
    assert_eq!(session.highlight_identity(), Some((pid, Some(10))));
    assert!(session.is_committing());
    assert_eq!(app.switching.pending_actions.len(), 2);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn expired_click_cannot_retire_a_replayed_cycle() {
    let (_directory, _events, mut app) = fixture();
    let now = Instant::now();
    app.ui
        .begin_session(app.switching.session().unwrap(), now)
        .unwrap();
    app.switching
        .left_down(input::next_sequence().unwrap(), 100, now)
        .unwrap();
    let newer = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.apply_input(newer).unwrap();
    assert!(app.switching.expire_click(now + Duration::from_secs(1)));
    app.drain_actions().unwrap();
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Select,
        generation: app.ui.generation(),
        pid: 42,
        window_id: Some(20),
        event_number: 0,
        mouse_down_ns: Some(100),
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    assert!(!newer.is_cancelled());
    assert_eq!(app.switching.session().unwrap().selected, 0);
}

#[test]
fn fresh_cycle_after_mouse_down_survives_the_delayed_selection_response() {
    let (_directory, _events, mut app) = fixture();
    let now = Instant::now();
    app.ui
        .begin_session(app.switching.session().unwrap(), now)
        .unwrap();
    app.switching
        .left_down(input::next_sequence().unwrap(), 100, now)
        .unwrap();
    let later = now + Duration::from_secs(1);
    app.action(Action::Navigate(Direction::Right)).unwrap();
    assert!(app.switching.expire_click(later));
    app.drain_actions().unwrap();
    app.switching
        .left_down(input::next_sequence().unwrap(), 200, later)
        .unwrap();
    assert!(!app.switching.expire_click(later + Duration::from_secs(1)));
    let newer = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.apply_input(newer).unwrap();
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Select,
        generation: app.ui.generation(),
        pid: 42,
        window_id: Some(20),
        event_number: 0,
        mouse_down_ns: Some(100),
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    app.drain_actions().unwrap();
    assert_eq!(app.switching.session().unwrap().selected, 0);
    let error = app
        .mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation: app.ui.generation(),
            pid: 42,
            window_id: Some(10),
            event_number: 0,
            mouse_down_ns: Some(200),
            sequence: input::next_sequence().unwrap(),
        })
        .unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(!newer.is_cancelled());
    assert_eq!(
        app.switching.pending_actions.front().unwrap().sequence,
        newer.sequence
    );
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
            event_number: 0,
            mouse_down_ns: None,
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
            event_number: 0,
            mouse_down_ns: None,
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

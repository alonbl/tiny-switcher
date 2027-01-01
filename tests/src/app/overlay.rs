use super::*;
use crate::input::key;

#[test]
fn refresh_shortens_large_labels_but_retires_an_unrepresentable_snapshot() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let generation = app.ui.generation();
    let pid = std::process::id() as i32;
    app.tracker.apps.get_mut(&pid).unwrap().info.name = "x".repeat(1024 * 1024);
    app.switching.overlay_revision = u64::MAX;
    app.refresh_overlay(Instant::now()).unwrap();
    assert!(app.ui.accepts(generation));
    assert!(app.switching.session().is_some());
    app.action(Action::Navigate(Direction::Right)).unwrap();

    app.tracker.fixture_many_apps(100_000..111_000);
    app.switching.overlay_revision = u64::MAX;
    app.refresh_overlay(app.switching.overlay_refresh).unwrap();
    assert!(app.switching.session().is_none());
    assert!(!app.ui.accepts(generation));
    app.action(Action::Navigate(Direction::Right)).unwrap();
    app.action(Action::Commit).unwrap();
}

#[test]
fn unchanged_inventory_skips_refresh_until_a_tracked_app_exits() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let deadline = app.switching.overlay_refresh;
    app.refresh_overlay(deadline).unwrap();
    assert_eq!(app.switching.overlay_refresh, deadline);
    app.tracker.remove_app(std::process::id() as i32);
    app.refresh_overlay(deadline).unwrap();
    assert!(app.switching.session().unwrap().entries.is_empty());
    app.action(Action::Cancel).unwrap();
}

#[test]
fn return_but_not_release_confirms_a_highlighted_app_after_the_last_window_closes() {
    for (action, deferred) in [
        (Action::Commit, false),
        (Action::Confirm, false),
        (Action::Commit, true),
        (Action::Confirm, true),
    ] {
        let (_directory, _events, mut app) = fixture();
        let session = app.switching.session_mut().unwrap();
        // An impossible PID makes reopen observable without launching an application.
        session.refresh(vec![Entry {
            pid: i32::MAX,
            window_id: None,
            closed: true,
            ..entry(20)
        }]);
        assert!(session.commit_target().is_none());
        app.ui.begin_session(session, Instant::now()).unwrap();
        let result = if deferred {
            let generation = app.ui.generation();
            app.action(Action::Navigate(Direction::Down)).unwrap();
            app.action(action).unwrap();
            // A later Command release must not overwrite a pending Return.
            app.action(Action::Commit).unwrap();
            app.layout(generation, NonZeroUsize::MIN, Instant::now())
        } else {
            app.action(action)
        };
        if action == Action::Confirm {
            assert_eq!(
                result.unwrap_err().to_string(),
                format!("Application {} has exited", i32::MAX)
            );
        } else {
            result.unwrap();
        }
        assert!(app.switching.session().is_none());
    }
}

#[test]
fn return_cannot_confirm_a_replacement_before_swift_displays_it() {
    for (prepared, acknowledge) in [(false, false), (false, true), (true, true)] {
        let (_directory, events, mut app) = make_fixture(true);
        app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
            .unwrap();
        expect_layout(&mut app, &events);
        if !prepared {
            app.ui
                .reveal(
                    app.switching.session().unwrap(),
                    Instant::now() + Duration::from_secs(1),
                    true,
                )
                .unwrap();
            expect_selection(&app, &events, 20);
        }
        app.tracker.fixture_close_window(crate::model::WindowKey {
            pid: std::process::id() as i32,
            id: 20,
        });
        let pressed = Input::new(Action::Confirm).unwrap();
        app.refresh_overlay(app.switching.overlay_refresh).unwrap();
        if prepared {
            assert!(!app.ui.can_confirm(pressed.uptime_ns));
            app.ui
                .reveal(
                    app.switching.session().unwrap(),
                    Instant::now() + Duration::from_secs(1),
                    true,
                )
                .unwrap();
            expect_layout(&mut app, &events);
        }
        let Event::Highlighted(generation, revision, displayed) =
            events.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("Missing replacement highlight receipt")
        };
        assert_eq!(generation, app.ui.generation());
        assert_eq!(revision, app.tracker.revision());
        expect_selection(&app, &events, 10);
        if acknowledge {
            app.ui.highlighted(generation, revision, displayed);
            assert!(app.ui.can_confirm(displayed));
        }
        app.apply_input(pressed).unwrap();
        assert!(app.switching.session().is_none());
        assert!(!app.ui.accepts(generation));
    }
}

#[test]
fn return_waiting_for_layout_navigates_the_original_grid() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let generation = app.ui.generation();
    let original = app.history.transition.target().unwrap();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Confirm).unwrap();
    app.tracker.fixture_close_window(original);
    app.refresh_overlay(app.switching.overlay_refresh).unwrap();
    app.layout(generation, NonZeroUsize::MIN, Instant::now())
        .unwrap();
    assert!(app.switching.session().is_none());
    assert_eq!(app.history.transition.target(), Some(original));
}

#[test]
fn queued_return_keeps_the_displayed_target_until_click_resolution() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let now = Instant::now();
    app.switching
        .left_down(input::next_sequence().unwrap(), 100, now)
        .unwrap();
    app.action(Action::Confirm).unwrap();
    let target = app.switching.session().unwrap().commit_target().unwrap();
    let key = crate::model::WindowKey {
        pid: target.pid,
        id: target.window_id.unwrap(),
    };
    app.tracker.fixture_close_window(key);
    app.refresh_overlay(app.switching.overlay_refresh).unwrap();
    assert_eq!(
        app.switching
            .session()
            .unwrap()
            .commit_target()
            .unwrap()
            .window_id,
        Some(key.id)
    );
    assert!(app.switching.expire_click(now + Duration::from_millis(200)));
    app.drain_actions().unwrap();
    assert!(app.switching.session().is_none());
    assert!(app.history.transition.target().is_some());
}

#[test]
fn return_does_not_activate_a_survivor_before_the_overlay_refreshes() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let generation = app.ui.generation();
    let target = app.switching.session().unwrap().commit_target().unwrap();
    let key = crate::model::WindowKey {
        pid: target.pid,
        id: target.window_id.unwrap(),
    };
    app.tracker.fixture_close_window(key);
    assert_eq!(
        candidates::collect(&app.tracker, Mode::AllWindows, None).len(),
        1
    );
    app.action(Action::Confirm).unwrap();
    assert!(app.switching.session().is_none());
    assert!(!app.ui.accepts(generation));
}

#[test]
fn commit_reconciles_a_departed_app_before_the_overlay_refresh_deadline() {
    for action in [Action::Commit, Action::Confirm] {
        let (_directory, _events, mut app) = fixture();
        app.tracker.fixture_windows();
        let entries = candidates::collect(&app.tracker, Mode::AllWindows, None);
        app.switching.set_session(Session::new(
            Mode::AllWindows,
            entries,
            CycleDirection::Forward,
            CurrentEntry::Present,
        ));
        app.switching.overlay_revision = app.tracker.revision();
        app.ui
            .begin_session(app.switching.session().unwrap(), Instant::now())
            .unwrap();
        let generation = app.ui.generation();
        let now = Instant::now();
        app.switching.overlay_refresh = now + OVERLAY_REFRESH;
        app.tracker.remove_app(std::process::id() as i32);
        app.refresh_overlay(now).unwrap();
        let session = app.switching.session().unwrap();
        assert!(session.commit_target().is_some());
        app.action(action).unwrap();
        assert!(app.switching.session().is_none());
        assert!(!app.ui.accepts(generation));
    }
}

#[test]
fn tapped_command_w_closes_the_window_presented_by_swift() {
    let (_directory, events, mut app) = make_fixture(true);
    app.switching.set_session(Session::new(
        Mode::AllWindows,
        vec![entry(10), entry(20)],
        CycleDirection::Forward,
        CurrentEntry::Present,
    ));
    app.switching.overlay_revision = app.tracker.revision();
    let session = app.switching.session().unwrap();
    let now = Instant::now();
    app.ui.begin_session(session, now).unwrap();
    app.ui
        .reveal(session, now + Duration::from_secs(1), true)
        .unwrap();
    expect_layout(&mut app, &events);
    expect_layout(&mut app, &events);
    expect_selection(&app, &events, 20);
    app.apply_input(Input::fixture_command_key(key::TAB, key::W, 1))
        .unwrap();
    unsafe extern "C" {
        fn mach_absolute_time() -> u64;
    }
    for timestamp in [unsafe { mach_absolute_time() }, 0] {
        let close = Input::fixture_command_key(key::TAB, key::W, timestamp);
        assert_eq!(close.action, Action::CloseSelected);
        assert_eq!(
            app.apply_input(close).unwrap_err().to_string(),
            "Selected window 20 has closed"
        );
    }
}

#[test]
fn command_escape_dismisses_the_previous_window_highlight_without_switching() {
    for (mode, shortcut) in [(Mode::AllWindows, key::TAB), (Mode::AppWindows, key::GRAVE)] {
        let (_directory, events, mut app) = make_fixture(true);
        let original = app.history.current_focus();
        app.action(Action::Cycle(mode, CycleDirection::Forward))
            .unwrap();
        expect_layout(&mut app, &events);
        app.ui
            .reveal(
                app.switching.session().unwrap(),
                Instant::now() + Duration::from_secs(1),
                true,
            )
            .unwrap();
        expect_selection(&app, &events, 20);
        let cancel = Input::fixture_command_key(shortcut, key::ESCAPE, 0);
        assert_eq!(cancel.action, Action::Cancel);
        app.apply_input(cancel).unwrap();
        assert!(!app.ui.visible());
        assert!(!app.switching.active());
        app.action(Action::Commit).unwrap();
        assert_eq!(app.history.current_focus(), original);
    }
}

#[test]
fn arrow_updates_the_prepared_swift_selection_without_rebuilding() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    app.action(Action::Navigate(Direction::Right)).unwrap();
    expect_selection(&app, &events, 10);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn grave_cycles_from_the_highlight_instead_of_the_frontmost_app() {
    for (direction, expected) in [(CycleDirection::Forward, 30), (CycleDirection::Reverse, 10)] {
        let (_directory, events, mut app) = make_fixture(true);
        let front = std::process::id() as i32;
        let mut original = entry(1);
        original.pid = front;
        let entries = vec![entry(10), original, entry(20), entry(30)];
        let mut session = Session::new(
            Mode::AllWindows,
            entries,
            CycleDirection::Forward,
            CurrentEntry::Absent,
        )
        .unwrap();
        session.select(2);
        let now = Instant::now();
        app.ui.begin_session(&session, now).unwrap();
        app.switching.set_session(Some(session));
        expect_layout(&mut app, &events);
        let original = app.history.current_focus();
        app.ui
            .reveal(
                app.switching.session().unwrap(),
                now + Duration::from_secs(1),
                true,
            )
            .unwrap();
        expect_selection(&app, &events, 20);
        app.action(Action::Cycle(Mode::AppWindows, direction))
            .unwrap();
        expect_layout(&mut app, &events);
        expect_selection(&app, &events, expected);
        let scoped = app.switching.session().unwrap();
        assert_eq!(scoped.scope_pid, Some(42));
        assert_eq!(scoped.entries, [entry(10), entry(20), entry(30)]);
        assert_eq!(scoped.commit_target(), Some(&entry(expected)));
        app.action(Action::Cancel).unwrap();
        app.action(Action::Commit).unwrap();
        assert_eq!(app.history.current_focus(), original);
    }
}

#[test]
fn grave_keeps_the_all_windows_overlay_on_an_app_only_highlight() {
    let (_directory, events, mut app) = make_fixture(true);
    let mut placeholder = entry(1);
    placeholder.pid = 43;
    placeholder.window_id = None;
    let session = Session::new(
        Mode::AllWindows,
        vec![entry(10), placeholder.clone()],
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    app.ui.begin_session(&session, Instant::now()).unwrap();
    app.switching.set_session(Some(session));
    expect_layout(&mut app, &events);
    let generation = app.ui.generation();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    assert!(app.ui.accepts(generation));
    let session = app.switching.session().unwrap();
    assert_eq!(session.mode, Mode::AllWindows);
    assert_eq!(session.commit_target(), Some(&placeholder));
    app.action(Action::Cancel).unwrap();
}

#[test]
fn mode_change_waits_for_focus_without_restarting_the_reveal_delay() {
    for (first, next) in [
        (Mode::AllWindows, Mode::AppWindows),
        (Mode::AppWindows, Mode::AllWindows),
    ] {
        let (_directory, events, mut app) = make_fixture(true);
        let pid = std::process::id() as i32;
        let mut initial = Input::new(Action::Cycle(first, CycleDirection::Forward)).unwrap();
        initial.pressed_at -= Duration::from_millis(250);
        app.apply_input(initial).unwrap();
        expect_layout(&mut app, &events);
        let retired = app.ui.generation();
        let session = app.switching.session_mut().unwrap();
        let closing = session
            .entries
            .iter()
            .position(|entry| entry.window_id == Some(10))
            .unwrap();
        session.watch_close(closing, Instant::now());
        let deadlines = session.close_requests.clone();
        app.history = History::default();
        let input = Input::new(Action::Cycle(next, CycleDirection::Forward)).unwrap();
        app.cycle_for_frontmost(next, CycleDirection::Forward, input, Some(pid))
            .unwrap();
        assert!(!app.ui.accepts(retired));
        assert!(app.switching.session().is_none());
        assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
        app.observe_focus(&mut EventBatch::default(), pid, Some(20));
        app.history.transition.begin(
            crate::model::WindowKey { pid, id: 20 },
            SessionGeneration::INITIAL,
            Instant::now(),
        );
        app.resume_startup(Instant::now()).unwrap();
        expect_layout(&mut app, &events);
        let session = app.switching.session().unwrap();
        assert_eq!(session.mode, next);
        assert_eq!(session.close_requests, deadlines);
        app.ui.reveal(session, input.pressed_at, true).unwrap();
        expect_selection(&app, &events, 10);
        app.action(Action::Commit).unwrap();
        assert!(app.switching.session().unwrap().is_committing());
        app.action(Action::Cancel).unwrap();
    }
}

#[test]
fn resolved_navigation_updates_the_highlight_while_release_waits_for_close() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let now = Instant::now();
    app.switching.session_mut().unwrap().watch_close(1, now);
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    let Event::Layout { generation, .. } = events.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("missing replacement layout")
    };
    app.ui
        .reveal(
            app.switching.session().unwrap(),
            now + Duration::from_secs(1),
            true,
        )
        .unwrap();
    expect_selection(&app, &events, 10);
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.layout(generation, NonZeroUsize::MIN, Instant::now())
        .unwrap();
    assert!(app.switching.session().unwrap().is_committing());
    expect_selection(&app, &events, 20);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn swift_receives_replacement_snapshots_before_and_after_reveal() {
    let (_directory, events, mut app) = make_fixture(true);
    for mode in [Mode::AllWindows, Mode::AppWindows, Mode::AllWindows] {
        app.action(Action::Cycle(mode, CycleDirection::Forward))
            .unwrap();
        expect_layout(&mut app, &events);
        if mode == Mode::AppWindows {
            app.ui
                .reveal(
                    app.switching.session().unwrap(),
                    Instant::now() + Duration::from_secs(1),
                    true,
                )
                .unwrap();
            expect_selection(&app, &events, 10);
        }
    }
    expect_selection(&app, &events, 10);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn release_before_first_layout_ignores_the_retired_reply() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.tracker.apps.clear();
    assert!(app.action(Action::Commit).is_err());
    let Event::Layout {
        generation,
        columns,
        ..
    } = events.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("missing layout")
    };
    app.layout(generation, columns, Instant::now()).unwrap();
    assert!(app.switching.session().is_none());
    assert!(!app.ui.accepts(generation));
}

#[test]
fn rapid_cycle_and_release_retire_a_blocked_document_read() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.browser_icons
        .tick(
            &mut app.tracker,
            &mut app.ui,
            app.switching.session(),
            Instant::now(),
        )
        .unwrap();
    let (events, results) = sync_channel(1);
    app.browser_icons.block_document_read(generation, events);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let error = app.action(Action::Commit).unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(!app.ui.accepts(generation));
    app.browser_icons
        .tick(
            &mut app.tracker,
            &mut app.ui,
            app.switching.session(),
            Instant::now(),
        )
        .unwrap();
    assert!(matches!(
        results.recv_timeout(Duration::from_secs(2)),
        Ok(Event::BrowserDocument(_))
    ));
}

#[test]
fn favicon_image_retries_coalesce_and_reject_hidden_or_retired_sessions() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    let now = Instant::now();
    let due = Some(now + Duration::from_millis(500));
    assert_eq!(
        app.browser_icons
            .retry(&app.ui, generation, PageId::new(1).unwrap(), now),
        due
    );
    assert_eq!(
        app.browser_icons.retry(
            &app.ui,
            generation,
            PageId::new(1).unwrap(),
            now + Duration::from_millis(100)
        ),
        due
    );
    assert!(
        app.browser_icons
            .retry(
                &app.ui,
                generation.next().unwrap(),
                PageId::new(1).unwrap(),
                now
            )
            .is_none()
    );
    app.ui.hide().unwrap();
    assert!(
        app.browser_icons
            .retry(&app.ui, generation, PageId::new(1).unwrap(), now)
            .is_none()
    );
}

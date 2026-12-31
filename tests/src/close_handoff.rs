use super::*;
use crate::input::Action;

#[test]
fn command_w_does_not_watch_a_stale_window_after_interrupting_a_switch() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let now = Instant::now();
    app.history.observe(pid, Some(10));
    app.history.transition.begin(
        crate::model::WindowKey { pid, id: 20 },
        app.ui.generation(),
        now,
    );
    app.watch_close(Some(pid), now, now, || Ok(Some(pid)))
        .unwrap();
    assert!(app.pending_close.is_none());
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
}

#[test]
fn verified_close_after_wake_resumes_tracking_without_an_activation() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    let source = WindowKey {
        pid: std::process::id() as i32,
        id: 30,
    };
    app.tracker.fixture_close_source(source);
    app.suspend_workspace(crate::input::latest_sequence())
        .unwrap();
    let mut batch = super::super::EventBatch {
        resume_workspace: true,
        ..Default::default()
    };
    assert!(!app.take_workspace_recovery(&mut batch));
    let now = Instant::now();
    app.watch_close(Some(source.pid), now, now, || Ok(Some(source.pid)))
        .unwrap();
    assert!(app.take_workspace_recovery(&mut batch));
    assert!(!app.awaiting_workspace_activation);
    assert!(!app.take_workspace_recovery(&mut batch));
    assert_eq!(app.pending_close.as_ref().unwrap().window.key, source);
}

#[test]
fn delayed_command_w_uses_the_original_press_for_polling_and_expiry() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    app.history.observe(pid, Some(10));
    let pressed = Instant::now();
    let delivered = pressed + Duration::from_millis(1500);
    let deadline = pressed + Duration::from_secs(2);
    for source in [None, Some(pid + 1)] {
        app.watch_close(source, pressed, delivered, || Ok(Some(pid)))
            .unwrap();
        assert!(app.pending_close.is_none());
    }
    app.watch_close(Some(pid), pressed, delivered, || Ok(Some(pid)))
        .unwrap();
    let pending = app.pending_close.as_ref().unwrap();
    assert_eq!(pending.deadline, deadline);
    assert!(matches!(
        pending.stage,
        CloseStage::WaitingForClose { next_check } if next_check <= delivered
    ));
    app.check_closed_window(deadline, || false).unwrap();
    assert!(app.pending_close.is_none());
    app.watch_close(Some(pid), pressed, deadline, || {
        panic!("expired input queried focus")
    })
    .unwrap();
    assert!(app.pending_close.is_none());
}

#[test]
fn queued_activation_round_trip_cancels_handoff_without_recording_stale_focus() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    app.history.observe(pid, Some(10));
    let now = Instant::now();
    app.watch_close(Some(pid), now, now, || Ok(Some(pid)))
        .unwrap();
    let mut batch = super::super::EventBatch::default();
    app.activated(&mut batch, pid, true, Some(pid)).unwrap();
    assert!(app.pending_close.is_some());
    app.activated(&mut batch, pid + 1, false, Some(pid))
        .unwrap();
    assert_eq!(app.history.current_focus(), Some((pid, Some(10))));
    app.activated(&mut batch, pid, true, Some(pid)).unwrap();
    assert!(app.pending_close.is_none());
}

#[test]
fn mouse_handoff_waits_for_the_clicked_apps_last_window_to_retire() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let source = WindowKey {
        pid: pid + 1,
        id: 30,
    };
    app.tracker.fixture_close_source(source);
    app.history.observe(pid, Some(20));
    app.history.observe(source.pid, Some(source.id));
    let now = Instant::now();
    app.watch_mouse_close(now);
    let poll = |app: &mut App| {
        app.poll_close(
            now,
            || false,
            || Ok(Some(source.pid)),
            |_| panic!("ordinary clicks must not poll AX"),
            |tracker| {
                tracker.fixture_inventory(source.pid, None);
                Ok(())
            },
            |_| panic!("no unresolved surfaces"),
        )
        .unwrap()
        .map(|(_, target)| target)
    };
    assert_eq!(poll(&mut app), None);
    assert!(!app.tracker.enumerating(source.pid));
    app.tracker.fixture_close_window(source);
    app.reconcile_closed_windows(vec![source], || Ok(Some(source.pid)))
        .unwrap();
    assert_eq!(poll(&mut app), None);
    app.tracker.fixture_finish_enumeration(source.pid, true);
    assert_eq!(poll(&mut app), Some(WindowKey { pid, id: 20 }));
    assert_eq!(poll(&mut app), None);
}

#[test]
fn command_w_hands_off_despite_existing_offscreen_surfaces_without_marking_app_closed() {
    for (complete, visible) in [(true, false), (true, true), (false, false)] {
        let (_directory, _events, mut app) = super::super::tests::fixture();
        app.action(Action::Cancel).unwrap();
        app.tracker.fixture_windows();
        let pid = std::process::id() as i32;
        let source = WindowKey {
            pid: pid + 1,
            id: 30,
        };
        app.tracker.fixture_close_source(source);
        app.tracker.fixture_inventory(source.pid, Some(31));
        app.history.observe(pid, Some(20));
        app.history.observe(source.pid, Some(source.id));
        let now = Instant::now();
        app.watch_close(Some(source.pid), now, now, || Ok(Some(source.pid)))
            .unwrap();
        app.tracker.fixture_close_window(source);
        app.reconcile_closed_windows(vec![source], || Ok(Some(source.pid)))
            .unwrap();
        let poll = |app: &mut App, at, visible| {
            app.poll_close(
                at,
                || false,
                || Ok(Some(source.pid)),
                |_| panic!("already retired"),
                |tracker| {
                    tracker.fixture_inventory(source.pid, Some(31));
                    Ok(())
                },
                |owner| {
                    assert_eq!(owner, source.pid);
                    Ok(visible)
                },
            )
            .unwrap()
            .map(|(_, target)| target)
        };
        assert_eq!(poll(&mut app, now, visible), None);
        app.tracker.fixture_finish_enumeration(source.pid, complete);
        assert_eq!(
            poll(&mut app, now, visible),
            (complete && !visible).then_some(WindowKey { pid, id: 20 })
        );
        if !complete || visible {
            let retry = now + CLOSE_POLL;
            assert_eq!(poll(&mut app, now, false), None);
            assert!(!app.tracker.enumerating(source.pid));
            assert_eq!(poll(&mut app, retry, false), None);
            app.tracker.fixture_finish_enumeration(source.pid, true);
            assert_eq!(
                poll(&mut app, retry, false),
                Some(WindowKey { pid, id: 20 })
            );
        }
        assert!(app.pending_close.is_none());
        assert!(!app.tracker.app_windows_closed(source.pid));
        assert_eq!(app.history.current_focus(), Some((source.pid, None)));
    }
}

fn start_close(app: &mut App, pressed: Instant) -> WindowKey {
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let source = WindowKey {
        pid: pid + 1,
        id: 30,
    };
    app.tracker.fixture_close_source(source);
    app.history.observe(pid, Some(10));
    app.history.observe(pid, Some(20));
    app.history.observe(source.pid, Some(source.id));
    app.watch_close(Some(source.pid), pressed, pressed, || Ok(Some(source.pid)))
        .unwrap();
    let poll = |app: &mut App, now, live| {
        app.poll_close(
            now,
            || false,
            || Ok(Some(source.pid)),
            |window| {
                assert_eq!(window.key, source);
                Ok(live)
            },
            |_| panic!("inventory before confirmation"),
            |_| panic!("visibility before confirmation"),
        )
        .unwrap()
    };
    assert!(poll(app, pressed + CLOSE_POLL, true).is_none());
    assert!(!app.tracker.enumerating(source.pid));
    app.tracker.fixture_close_window(source);
    let closed = pressed + 2 * CLOSE_POLL;
    assert!(poll(app, closed, false).is_none());
    assert!(poll(app, closed, false).is_none());
    assert!(app.tracker.enumerating(source.pid));
    source
}

#[test]
fn handoff_requests_the_previous_window_once_only_after_fresh_closure_evidence() {
    for (complete, unresolved, fast) in [
        (true, None, false),
        (false, None, false),
        (true, None, true),
        (true, Some(31), true),
    ] {
        let (_directory, _events, mut app) = super::super::tests::fixture();
        let pressed = Instant::now();
        let pid = start_close(&mut app, pressed).pid;
        let now = pressed + 3 * CLOSE_POLL;
        let poll = |app: &mut App, queued| {
            app.poll_close(
                now,
                || queued,
                || Ok(Some(pid)),
                |_| panic!("polled a closed window"),
                |tracker| {
                    assert!(!queued && !tracker.enumerating(pid));
                    tracker.fixture_inventory(pid, unresolved);
                    Ok(())
                },
                |_| panic!("new surfaces must block handoff"),
            )
            .unwrap()
            .map(|(_, target)| target)
        };
        assert_eq!(poll(&mut app, false), None);
        app.tracker.fixture_finish_enumeration(pid, true);
        assert_eq!(poll(&mut app, true), None);
        app.tracker.queue_refresh(pid);
        if !fast {
            assert_eq!(poll(&mut app, false), None);
        }
        app.tracker.fixture_finish_enumeration(pid, complete);
        let previous = WindowKey {
            pid: std::process::id() as i32,
            id: 20,
        };
        assert_eq!(
            poll(&mut app, false),
            (complete && unresolved.is_none()).then_some(previous)
        );
        if !complete || unresolved.is_some() {
            let deadline = pressed + CLOSE_CONFIRMATION_TIMEOUT;
            assert_eq!(app.pending_close.as_ref().unwrap().deadline, deadline);
            app.check_closed_window(deadline, || false).unwrap();
        }
        assert!(app.pending_close.is_none());
        assert_eq!(poll(&mut app, false), None);
    }
}

#[test]
fn late_enumeration_cannot_resume_an_expired_or_cancelled_handoff() {
    for cancel in [false, true] {
        let (_directory, _events, mut app) = super::super::tests::fixture();
        let pressed = Instant::now();
        let pid = start_close(&mut app, pressed).pid;
        let deadline = pressed + CLOSE_CONFIRMATION_TIMEOUT;
        if cancel {
            app.user_interaction(|| panic!("no pending focus")).unwrap();
        } else {
            app.check_closed_window(deadline, || false).unwrap();
        }
        assert!(app.pending_close.is_none());
        assert!(app.tracker.enumerating(pid));
        app.tracker.fixture_finish_enumeration(pid, true);
        app.check_closed_window(deadline, || false).unwrap();
        assert!(app.history.transition.target().is_none());
    }
}

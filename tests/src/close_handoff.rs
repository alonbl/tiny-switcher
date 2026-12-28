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
    app.history.expect_focus(
        crate::model::WindowKey { pid, id: 20 },
        app.ui.generation(),
        now,
    );
    app.watch_close(Some(pid), now, now, || Ok(Some(pid)))
        .unwrap();
    assert!(app.pending_close.is_none());
    assert_eq!(app.history.pending_focus(), None);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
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
fn ready_handoff_waits_for_queued_interaction_without_extending_its_deadline() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    app.history.observe(pid, Some(10));
    let now = Instant::now();
    for expire in [false, true] {
        app.watch_close(Some(pid), now, now, || Ok(Some(pid)))
            .unwrap();
        let pending = app.pending_close.as_mut().unwrap();
        pending.stage = CloseStage::Ready;
        let deadline = pending.deadline;
        app.check_closed_window(now, || true).unwrap();
        assert_eq!(app.pending_close.as_ref().unwrap().deadline, deadline);
        if expire {
            app.check_closed_window(deadline, || true).unwrap();
        } else {
            app.user_interaction(|| panic!("no pending focus")).unwrap();
        }
        assert!(app.pending_close.is_none());
        assert!(app.history.pending_focus().is_none());
    }
}

#[test]
fn ready_handoff_waits_for_a_new_periodic_pass_under_the_original_deadline() {
    let (_directory, _events, mut app) = super::super::tests::fixture();
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    app.history.observe(pid, Some(10));
    let now = Instant::now();
    app.watch_close(Some(pid), now, now, || Ok(Some(pid)))
        .unwrap();
    let pending = app.pending_close.as_mut().unwrap();
    pending.stage = CloseStage::Ready;
    let deadline = pending.deadline;

    app.tracker.fixture_initializing();
    app.check_closed_window(now + CLOSE_POLL, || false).unwrap();
    let pending = app.pending_close.as_ref().unwrap();
    assert!(matches!(pending.stage, CloseStage::Enumerating));
    assert_eq!(pending.deadline, deadline);
    app.check_closed_window(deadline, || false).unwrap();
    assert!(app.pending_close.is_none());
    assert!(app.tracker.enumerating(pid));
}

#[test]
fn late_enumeration_cannot_resume_an_expired_or_cancelled_handoff() {
    for cancel in [false, true] {
        let (_directory, _events, mut app) = super::super::tests::fixture();
        app.action(Action::Cancel).unwrap();
        app.tracker.fixture_windows();
        let pid = std::process::id() as i32;
        let window = app.tracker.apps[&pid]
            .windows
            .iter()
            .next()
            .unwrap()
            .clone();
        let deadline = Instant::now() + Duration::from_secs(2);
        app.tracker.queue_close_confirmation(pid);
        app.pending_close = Some(PendingClose {
            window,
            stage: CloseStage::Enumerating,
            deadline,
        });
        if cancel {
            app.action(Action::Cancel).unwrap();
        } else {
            app.check_closed_window(deadline, || false).unwrap();
        }
        assert!(app.pending_close.is_none());
        assert!(app.tracker.enumerating(pid));
        app.tracker.fixture_windows();
        app.check_closed_window(deadline, || false).unwrap();
        assert!(app.history.pending_focus().is_none());
    }
}

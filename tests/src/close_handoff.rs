use super::*;
use crate::input::Action;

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
    app.watch_close(pressed, delivered, || Ok(Some(pid)))
        .unwrap();
    let pending = app.pending_close.as_ref().unwrap();
    assert_eq!(pending.deadline, deadline);
    assert!(matches!(
        pending.stage,
        CloseStage::WaitingForClose { next_check } if next_check <= delivered
    ));
    app.check_closed_window(deadline).unwrap();
    assert!(app.pending_close.is_none());
    app.watch_close(pressed, deadline, || panic!("expired input queried focus"))
        .unwrap();
    assert!(app.pending_close.is_none());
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
            app.check_closed_window(deadline).unwrap();
        }
        assert!(app.pending_close.is_none());
        assert!(app.tracker.enumerating(pid));
        app.tracker.fixture_windows();
        app.check_closed_window(deadline).unwrap();
        assert!(app.history.pending_focus().is_none());
    }
}

use super::*;
use crate::input::Action;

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
            next_check: Instant::now(),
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

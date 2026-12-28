use super::*;

fn cycle(mode: Mode) -> Input {
    Input::new(Action::Cycle(mode, CycleDirection::Forward)).unwrap()
}

#[test]
fn interrupted_startup_retires_newer_presses_before_a_trailing_repeat() {
    let mut switching = Switching::new();
    let first = cycle(Mode::AllWindows);
    let second = cycle(Mode::AppWindows);
    switching.wait_for_startup(7, first);
    for input in [second, first] {
        assert!(!switching.admit(input).unwrap());
    }
    assert_eq!(switching.pending_actions.len(), 3);
    switching.cancel(false);
    assert!(second.is_cancelled());
    assert!(switching.next_action().is_none());
    assert!(!switching.active());
}

#[test]
fn cancellation_followed_by_a_new_press_has_an_independent_deadline_and_release() {
    let mut switching = Switching::new();
    let first = cycle(Mode::AppWindows);
    switching.wait_for_startup(7, first);
    assert!(
        !switching
            .admit(Input::new(Action::Commit).unwrap())
            .unwrap()
    );
    assert!(
        switching
            .admit(Input::new(Action::Cancel).unwrap())
            .unwrap()
    );
    switching.cancel(false);
    let mut next = cycle(Mode::AllWindows);
    next.pressed_at = first.pressed_at + STARTUP_TIMEOUT;
    switching.wait_for_startup(8, next);
    let release = Input::new(Action::Commit).unwrap();
    assert!(!switching.admit(release).unwrap());
    assert!(switching.timeout(next.pressed_at).is_none());
    assert!(switching.next_action().is_none());
    assert_eq!(switching.pending_actions.len(), 2);
    assert_eq!(switching.pending_actions[0].sequence, next.sequence);
    assert_eq!(switching.pending_actions[1].sequence, release.sequence);
    assert!(
        switching
            .timeout(next.pressed_at + STARTUP_TIMEOUT)
            .is_some()
    );
}

use super::*;

#[test]
fn registered_shortcuts_route_both_modes_and_directions() {
    assert_eq!(action(1), Some(Action::Cycle(Mode::AllWindows, false)));
    assert_eq!(action(2), Some(Action::Cycle(Mode::AllWindows, true)));
    assert_eq!(action(3), Some(Action::Cycle(Mode::AppWindows, false)));
    assert_eq!(action(4), Some(Action::Cycle(Mode::AppWindows, true)));
    assert_eq!(action(99), None);
}

#[test]
fn quick_release_commits_once_even_without_modifier_events() {
    let mut hold = Hold::default();
    let now = Instant::now();
    let interval = Duration::from_millis(30);
    assert_eq!(
        hold.press(1, now, interval),
        Some(Action::Cycle(Mode::AllWindows, false))
    );
    assert_eq!(hold.poll(0, now, interval), Some(Action::Commit));
    assert_eq!(hold.poll(0, now + interval, interval), None);
}

#[test]
fn key_release_stops_repeat_but_command_release_commits() {
    let mut hold = Hold::default();
    let now = Instant::now();
    let interval = Duration::from_millis(30);
    hold.press(4, now, interval);
    assert_eq!(hold.poll(CMD, now, interval), None);
    assert_eq!(hold.poll(CMD, now + interval, interval), action(4));
    hold.release(3);
    assert_eq!(hold.poll(CMD, now + interval * 2, interval), action(4));
    hold.release(4);
    assert_eq!(hold.poll(CMD, now + interval * 3, interval), None);
    assert_eq!(
        hold.poll(0, now + interval * 4, interval),
        Some(Action::Commit)
    );
}

#[test]
fn cancellation_does_not_commit_on_release_or_repeat() {
    for id in [10, 14] {
        let mut hold = Hold::default();
        let now = Instant::now();
        let interval = Duration::from_millis(30);
        hold.press(1, now, interval);
        assert_eq!(hold.press(id, now, interval), action(id));
        assert_eq!(hold.poll(0, now + interval, interval), None);
    }
}

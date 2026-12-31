use super::*;

impl Hotkeys {
    pub(crate) fn fixture_registered_cycle() -> Input {
        let (mut state, events) = registered_fixture();
        state.press(1, Instant::now(), 1);
        next_input(&events)
    }

    pub(crate) fn finish_fixture_input(input: Input) {
        Hold::default().finish_input(input);
    }
}

#[test]
fn registered_shortcuts_route_both_modes_and_directions() {
    assert_eq!(
        action(1),
        Some(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
    );
    assert_eq!(
        action(2),
        Some(Action::Cycle(Mode::AllWindows, CycleDirection::Reverse))
    );
    assert_eq!(
        action(3),
        Some(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
    );
    assert_eq!(
        action(4),
        Some(Action::Cycle(Mode::AppWindows, CycleDirection::Reverse))
    );
    assert_eq!(action(99), None);
}

#[test]
fn registered_command_w_preserves_press_time_and_release_without_repeating() {
    let (mut state, events) = registered_fixture();
    let now = Instant::now();
    state.press(1, now, 1);
    next_input(&events);
    state.press(CLOSE_SELECTED, now, 123);
    let close = next_input(&events);
    assert_eq!(close.action, Action::CloseSelected);
    assert_eq!(close.uptime_ns, 123);
    assert_eq!(
        state.hold.poll(CMD, now + state.delay, state.interval),
        None
    );
    assert_eq!(
        state.hold.poll(0, now + state.delay, state.interval),
        Some(Action::Commit)
    );
}

#[test]
fn quick_release_commits_once_even_without_modifier_events() {
    let mut hold = Hold::default();
    let now = Instant::now();
    let interval = Duration::from_millis(30);
    assert_eq!(
        hold.press(1, now, interval),
        Some(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
    );
    assert_eq!(hold.poll(0, now, interval), Some(Action::Commit));
    assert_eq!(hold.poll(0, now + interval, interval), None);
}

#[test]
fn consuming_older_terminal_input_preserves_the_newer_registered_gesture() {
    for action in [Action::Commit, Action::Cancel, Action::Confirm] {
        let (mut state, events) = registered_fixture();
        let now = Instant::now();
        state.press(1, now, 1);
        let first = next_input(&events);
        if action == Action::Commit {
            assert_eq!(state.hold.poll(0, now, state.interval), Some(action));
        }
        let terminal = Input::new(action).unwrap();
        state.press(3, now, 2);
        let second = next_input(&events);
        for input in [first, terminal, second] {
            state.hold.finish_input(input);
        }
        assert_eq!(
            state.hold.poll(CMD, now + state.delay, state.interval),
            Some(second.action)
        );
        assert_eq!(
            state.hold.poll(0, now + state.delay, state.interval),
            Some(Action::Commit)
        );
        assert_eq!(state.hold.poll(0, now + state.delay, state.interval), None);
    }
}

#[test]
fn terminal_input_cancels_the_current_hold_even_after_a_queued_repeat() {
    for action in [Action::Cancel, Action::Confirm] {
        let (mut state, events) = registered_fixture();
        let now = Instant::now();
        state.press(1, now, 1);
        let press = next_input(&events);
        let terminal = Input::new(action).unwrap();
        state.sender.try_send(Event::Input(terminal)).unwrap();
        let repeat = state
            .hold
            .poll(CMD, now + state.delay, state.interval)
            .unwrap();
        state.send(repeat, None);
        state.hold.finish_input(next_input(&events));
        let queued = next_input(&events);
        assert_eq!(queued.sequence, press.sequence);
        assert!(queued.is_cancelled());
        assert_eq!(
            state.hold.poll(CMD, now + state.delay * 2, state.interval),
            None
        );
        assert_eq!(
            state.hold.poll(0, now + state.delay * 2, state.interval),
            None
        );
    }
}

#[test]
fn mouse_retirement_stops_registered_repeats_but_preserves_a_newer_press() {
    for newer_press in [false, true] {
        let (mut state, events) = registered_fixture();
        let now = Instant::now();
        state.press(1, now, 1);
        next_input(&events);
        let click = crate::input::next_sequence().unwrap();
        state.poll_at(CMD, now + state.delay, InputSequence(0));
        let queued_repeat = next_input(&events);
        assert!(queued_repeat.sequence <= click);
        if newer_press {
            state.press(3, now + state.delay, 2);
            assert!(next_input(&events).sequence > click);
        }
        state.poll_at(CMD, now + state.delay * 2, click);
        if newer_press {
            assert_eq!(
                next_input(&events).action,
                Action::Cycle(Mode::AppWindows, CycleDirection::Forward)
            );
        }
        assert!(events.try_recv().is_err());
        state.poll_at(0, now + state.delay * 2, click);
        if newer_press {
            let release = next_input(&events);
            assert_eq!(release.action, Action::Commit);
            assert!(release.sequence > click);
        }
        assert!(events.try_recv().is_err());
    }
}

fn registered_fixture() -> (State, std::sync::mpsc::Receiver<Event>) {
    let (sender, events) = std::sync::mpsc::sync_channel(8);
    (
        State {
            sender,
            hold: Hold::default(),
            latest_input: None,
            delay: Duration::from_millis(100),
            interval: Duration::from_millis(30),
        },
        events,
    )
}

fn next_input(events: &std::sync::mpsc::Receiver<Event>) -> Input {
    match events.try_recv().unwrap() {
        Event::Input(input) => input,
        _ => panic!("Expected registered input"),
    }
}

#[test]
fn registered_return_preserves_press_time_across_delayed_delivery() {
    let (mut state, events) = registered_fixture();
    state.press(14, Instant::now(), 123_000);
    let input = next_input(&events);
    assert_eq!(input.action, Action::Confirm);
    assert_eq!(input.uptime_ns, 123_000);
}

#[test]
fn registered_repeats_follow_shift_without_changing_the_held_shortcut() {
    for (id, mode) in [(1, Mode::AllWindows), (3, Mode::AppWindows)] {
        let (mut state, events) = registered_fixture();
        let now = Instant::now();
        state.press(id, now, 1);
        let press = next_input(&events);
        let due = now + state.delay;
        state.poll_at(CMD | SHIFT, due, InputSequence(0));
        let reverse = next_input(&events);
        assert_eq!(reverse.action, Action::Cycle(mode, CycleDirection::Reverse));
        assert_eq!(reverse.sequence, press.sequence);
        state.poll_at(CMD, due + state.interval, InputSequence(0));
        let forward = next_input(&events);
        assert_eq!(forward.action, Action::Cycle(mode, CycleDirection::Forward));
        assert_eq!(forward.sequence, press.sequence);
        state.hold.release(id);
        state.poll_at(CMD | SHIFT, due + state.interval * 2, InputSequence(0));
        assert!(events.try_recv().is_err());
    }
}

#[test]
fn key_release_stops_repeat_but_command_release_commits() {
    let mut hold = Hold::default();
    let now = Instant::now();
    let interval = Duration::from_millis(30);
    hold.press(4, now, interval);
    assert_eq!(hold.poll(CMD, now, interval), None);
    assert_eq!(hold.poll(CMD | SHIFT, now + interval, interval), action(4));
    hold.release(3);
    assert_eq!(hold.poll(CMD, now + interval * 2, interval), action(3));
    hold.release(4);
    assert_eq!(hold.poll(CMD, now + interval * 3, interval), None);
    assert_eq!(
        hold.poll(0, now + interval * 4, interval),
        Some(Action::Commit)
    );
}

#[test]
fn cancellation_does_not_commit_on_release_or_repeat() {
    for (id, expected) in [
        (10, Action::Cancel),
        (11, Action::Cancel),
        (14, Action::Confirm),
    ] {
        let mut hold = Hold::default();
        let now = Instant::now();
        let interval = Duration::from_millis(30);
        hold.press(1, now, interval);
        assert_eq!(hold.press(id, now, interval), Some(expected));
        assert_eq!(hold.poll(0, now + interval, interval), None);
    }
}

#[test]
fn registered_arrows_repeat_without_losing_command_release() {
    for (id, direction) in [
        (18, Direction::Left),
        (22, Direction::Right),
        (26, Direction::Down),
        (30, Direction::Up),
    ] {
        let mut hold = Hold::default();
        let now = Instant::now();
        let interval = Duration::from_millis(30);
        hold.press(1, now, interval);
        assert_eq!(
            hold.press(id, now, interval),
            Some(Action::Navigate(direction))
        );
        assert_eq!(
            hold.poll(CMD, now + interval, interval),
            Some(Action::Navigate(direction))
        );
        hold.release(id);
        assert_eq!(hold.poll(CMD, now + interval * 2, interval), None);
        assert_eq!(
            hold.poll(0, now + interval * 3, interval),
            Some(Action::Commit)
        );
        assert_eq!(hold.poll(0, now + interval * 4, interval), None);
    }
}

#[test]
fn command_arrow_can_finish_a_selection_started_by_the_event_tap() {
    for id in [19, 21, 23, 25, 27, 29, 31, 33] {
        let mut hold = Hold::default();
        let now = Instant::now();
        let interval = Duration::from_millis(30);
        assert!(matches!(
            hold.press(id, now, interval),
            Some(Action::Navigate(_))
        ));
        assert_eq!(hold.poll(0, now, interval), Some(Action::Commit));
        assert_eq!(hold.poll(0, now + interval, interval), None);
    }
    let mut hold = Hold::default();
    let now = Instant::now();
    let interval = Duration::from_millis(30);
    hold.press(18, now, interval);
    assert_eq!(hold.poll(0, now, interval), None);
}

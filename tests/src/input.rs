use super::*;

impl Input {
    pub(crate) fn fixture_command_key(shortcut: i64, key: i64, timestamp: u64) -> Self {
        use core_graphics::{
            event::{CGEvent, CGEventFlags},
            event_source::{CGEventSource, CGEventSourceStateID},
        };
        unsafe extern "C" {
            fn CGEventSetTimestamp(event: CGEventRef, timestamp: u64);
        }
        let (sender, receiver) = std::sync::mpsc::sync_channel(2);
        let mut state = TapState {
            timebase: MachTimebase::read().unwrap(),
            keys: Keys::default(),
            sender,
            tap: ptr::null_mut(),
        };
        for code in [shortcut, key] {
            let source = CGEventSource::new(CGEventSourceStateID::Private).unwrap();
            let event = CGEvent::new_keyboard_event(source, code as u16, true).unwrap();
            event.set_flags(CGEventFlags::CGEventFlagCommand);
            let raw = ptr::from_ref(&*event).cast_mut().cast();
            unsafe { CGEventSetTimestamp(raw, timestamp) };
            assert!(
                callback(
                    ptr::null_mut(),
                    KEY_DOWN,
                    raw,
                    ptr::from_mut(&mut state).cast()
                )
                .is_null()
            );
        }
        assert!(matches!(
            receiver.try_recv(),
            Ok(Event::Input(Input {
                action: Action::Cycle(..),
                ..
            }))
        ));
        let Event::Input(input) = receiver.try_recv().unwrap() else {
            panic!("Command shortcut did not reach the switcher");
        };
        if key == key::ESCAPE {
            assert_eq!(state.keys.handle(KEY_UP, key, CMD), (true, None));
            assert_eq!(state.keys.handle(FLAGS_CHANGED, 55, 0), (false, None));
        }
        input
    }
}

impl Keys {
    fn cancel_through(&mut self, sequence: InputSequence) {
        cancel_through(sequence);
        self.sync_progress();
    }
}

#[test]
fn independent_test_event_loops_do_not_cancel_each_others_input() {
    let queued = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    std::thread::spawn(move || {
        cancel_through(queued.sequence);
        assert!(queued.is_cancelled());
    })
    .join()
    .unwrap();
    assert!(!queued.is_cancelled());
}

#[test]
fn mouse_downs_signal_user_interaction_without_consuming_the_click() {
    use core_graphics::event::CGEventType;

    let (sender, receiver) = std::sync::mpsc::sync_channel(4);
    let mut state = TapState {
        timebase: MachTimebase::read().unwrap(),
        keys: Keys::default(),
        sender,
        tap: ptr::null_mut(),
    };
    for kind in [
        CGEventType::LeftMouseDown,
        CGEventType::RightMouseDown,
        CGEventType::OtherMouseDown,
    ] {
        let event = core_graphics::event::CGEvent::new(
            core_graphics::event_source::CGEventSource::new(
                core_graphics::event_source::CGEventSourceStateID::Private,
            )
            .unwrap(),
        )
        .unwrap();
        let raw = ptr::from_ref(&*event).cast_mut().cast();
        let result = callback(
            ptr::null_mut(),
            kind as u32,
            raw,
            ptr::from_mut(&mut state).cast(),
        );
        assert_eq!(result, raw);
        if kind as u32 == LEFT_DOWN {
            assert!(matches!(receiver.try_recv(), Ok(Event::LeftDown(..))));
        } else {
            assert!(matches!(receiver.try_recv(), Ok(Event::UserInteraction)));
        }
    }
}

#[test]
fn missed_command_release_is_recovered_once_for_the_original_hold() {
    let mut keys = Keys::default();
    let (_, action) = keys.handle(KEY_DOWN, key::TAB, CMD);
    keys.input(action.unwrap()).unwrap();
    assert_eq!(keys.poll_release(false), None);
    assert_eq!(keys.poll_release(true), None);
    assert_eq!(keys.poll_release(false), None);
    assert_eq!(keys.poll_release(false), Some(Action::Commit));
    assert_eq!(keys.handle(FLAGS_CHANGED, 55, 0), (false, None));
    assert_eq!(keys.poll_release(false), None);
    assert_eq!(keys.handle(KEY_UP, key::TAB, 0), (true, None));
}

#[test]
fn tapped_return_preserves_press_time_across_delayed_delivery() {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let mut state = TapState {
        timebase: MachTimebase {
            numer: 125,
            denom: 3,
        },
        keys: Keys::default(),
        sender,
        tap: ptr::null_mut(),
    };
    state.send(Action::Confirm, 2_509_973_200_468).unwrap();
    assert!(matches!(
        receiver.try_recv(),
        Ok(Event::Input(Input {
            action: Action::Confirm,
            uptime_ns: 104_582_216_686_166,
            ..
        }))
    ));
}

#[test]
fn tap_diagnostics_never_wait_for_capacity() {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let state = TapState {
        timebase: MachTimebase::read().unwrap(),
        keys: Keys::default(),
        sender,
        tap: ptr::null_mut(),
    };
    state.report(anyhow!("first")).unwrap();
    assert!(state.report(anyhow!("second")).is_err());
    assert!(
        matches!(receiver.try_recv(), Ok(Event::TapDiagnostic(error)) if error.to_string() == "first")
    );
}

#[test]
fn tap_recovery_preserves_held_keyups_but_retires_missed_releases() {
    let mut keys = Keys::default();
    keys.handle(10, 1, 0);
    keys.handle(10, 48, CMD);
    keys.handle(10, 4, CMD);
    keys.recover(|key| key != 48);
    assert!(!keys.suppresses_input());
    assert_eq!(keys.handle(12, 0, 0), (false, None));
    assert_eq!(keys.handle(11, 4, 0), (true, None));
    assert_eq!(keys.handle(11, 1, 0), (false, None));
    assert_eq!(
        keys.handle(10, 48, CMD),
        (
            true,
            Some(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        )
    );
}

#[test]
fn open_overlay_accepts_escape_and_return() {
    let mut keys = Keys {
        overlay_open: true,
        ..Keys::default()
    };
    assert_eq!(keys.handle(10, 53, 0), (true, Some(Action::Cancel)));
    assert_eq!(keys.handle(11, 53, 0), (true, None));
    assert_eq!(keys.handle(10, 36, 0), (true, Some(Action::Confirm)));
    assert_eq!(keys.handle(11, 36, 0), (true, None));
    assert_eq!(
        keys.handle(10, 13, CMD),
        (true, Some(Action::CloseSelected))
    );
}

#[test]
fn held_terminal_keys_cannot_end_a_new_gesture_until_repressed() {
    for (key, action) in [
        (key::ESCAPE, Action::Cancel),
        (key::RETURN, Action::Confirm),
    ] {
        for forwarded in [false, true] {
            let mut keys = Keys::default();
            if forwarded {
                assert_eq!(keys.handle(KEY_DOWN, key, 0), (false, None));
            } else {
                keys.handle(KEY_DOWN, key::TAB, CMD);
                assert_eq!(keys.handle(KEY_DOWN, key, CMD), (true, Some(action)));
                keys.handle(KEY_UP, key::TAB, CMD);
            }
            keys.handle(KEY_DOWN, key::GRAVE, CMD);
            assert_eq!(keys.handle(KEY_DOWN, key, CMD), (true, None));
            assert_eq!(keys.handle(KEY_UP, key, CMD), (!forwarded, None));
            assert_eq!(keys.handle(KEY_DOWN, key, CMD), (true, Some(action)));
            assert_eq!(keys.handle(KEY_UP, key, CMD), (true, None));
        }
    }
}

#[test]
fn terminal_keys_retire_held_cycles_until_their_own_keyup() {
    for (terminal, action) in [
        (key::ESCAPE, Action::Cancel),
        (key::RETURN, Action::Confirm),
    ] {
        let mut keys = Keys::default();
        keys.handle(KEY_DOWN, key::TAB, CMD);
        keys.set_overlay_open(true);
        assert_eq!(keys.handle(KEY_DOWN, terminal, CMD), (true, Some(action)));
        assert_eq!(keys.handle(KEY_UP, terminal, CMD), (true, None));
        assert_eq!(keys.handle(KEY_DOWN, key::TAB, CMD), (true, None));
        assert_eq!(keys.handle(FLAGS_CHANGED, 0, 0), (false, None));
        assert_eq!(
            keys.handle(KEY_DOWN, key::GRAVE, CMD),
            (
                true,
                Some(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
            )
        );
        assert_eq!(keys.handle(KEY_DOWN, key::TAB, CMD), (true, None));
        assert_eq!(keys.handle(KEY_UP, key::TAB, CMD), (true, None));
        assert_eq!(
            keys.handle(KEY_DOWN, key::TAB, CMD),
            (
                true,
                Some(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
            )
        );
    }
}

#[test]
fn command_release_retires_held_shortcuts_across_a_new_gesture() {
    for (held, fresh) in [(key::TAB, key::GRAVE), (key::GRAVE, key::TAB)] {
        let mut keys = Keys::default();
        let first = keys.handle(KEY_DOWN, held, CMD);
        keys.set_overlay_open(true);
        assert_eq!(
            keys.handle(FLAGS_CHANGED, 0, 0),
            (false, Some(Action::Commit))
        );
        assert!(matches!(
            keys.handle(KEY_DOWN, fresh, CMD),
            (true, Some(Action::Cycle(..)))
        ));
        assert_eq!(keys.handle(KEY_DOWN, held, CMD), (true, None));
        assert_eq!(keys.handle(KEY_UP, held, CMD), (true, None));
        assert_eq!(keys.handle(KEY_DOWN, held, CMD), first);
    }
}

#[test]
fn held_arrows_repeat_only_during_their_original_gesture() {
    for (arrow, direction) in [
        (key::LEFT, Direction::Left),
        (key::RIGHT, Direction::Right),
        (key::DOWN, Direction::Down),
        (key::UP, Direction::Up),
    ] {
        for (kind, key, flags) in [
            (FLAGS_CHANGED, 0, 0),
            (KEY_DOWN, key::ESCAPE, CMD),
            (KEY_DOWN, key::RETURN, CMD),
        ] {
            let mut keys = Keys::default();
            keys.handle(KEY_DOWN, key::TAB, CMD);
            keys.set_overlay_open(true);
            let navigation = (true, Some(Action::Navigate(direction)));
            assert_eq!(keys.handle(KEY_DOWN, arrow, CMD), navigation);
            assert_eq!(keys.handle(KEY_DOWN, arrow, CMD), navigation);
            keys.handle(kind, key, flags);
            keys.set_overlay_open(false);
            keys.handle(KEY_DOWN, key::GRAVE, CMD);
            assert_eq!(keys.handle(KEY_DOWN, arrow, CMD), (true, None));
            assert_eq!(keys.handle(KEY_UP, arrow, CMD), (true, None));
            assert_eq!(keys.handle(KEY_DOWN, arrow, CMD), navigation);
        }
    }
}

#[test]
fn arrows_pressed_during_dismissal_cannot_repeat_into_a_new_gesture() {
    for hide_before_press in [false, true] {
        let mut keys = Keys::default();
        keys.handle(KEY_DOWN, key::TAB, CMD);
        keys.set_overlay_open(true);
        keys.handle(KEY_UP, key::TAB, CMD);
        keys.handle(FLAGS_CHANGED, 0, 0);
        assert!(keys.handle(KEY_DOWN, key::DOWN, 0).0);
        if hide_before_press {
            keys.set_overlay_open(false);
        }
        keys.handle(KEY_DOWN, key::GRAVE, CMD);
        assert_eq!(keys.handle(KEY_DOWN, key::DOWN, CMD), (true, None));
        assert_eq!(keys.handle(KEY_UP, key::DOWN, CMD), (true, None));
        let navigation = (true, Some(Action::Navigate(Direction::Down)));
        assert_eq!(keys.handle(KEY_DOWN, key::DOWN, CMD), navigation);
        keys.handle(KEY_DOWN, key::TAB, CMD);
        assert_eq!(keys.handle(KEY_DOWN, key::DOWN, CMD), navigation);
    }
}

#[test]
fn mouse_selection_retires_queued_and_held_arrow_repeats() {
    let mut keys = Keys::default();
    keys.set_overlay_open(true);
    let (_, action) = keys.handle(KEY_DOWN, key::DOWN, CMD);
    let press = keys.input(action.unwrap()).unwrap();
    let click = next_sequence().unwrap();
    let (_, action) = keys.handle(KEY_DOWN, key::DOWN, CMD);
    assert_eq!(
        keys.input(action.unwrap()).unwrap().sequence,
        press.sequence
    );
    keys.cancel_through(click);
    keys.handle(KEY_DOWN, key::TAB, CMD);
    assert_eq!(keys.handle(KEY_DOWN, key::DOWN, CMD), (true, None));
    assert_eq!(keys.handle(KEY_UP, key::DOWN, CMD), (true, None));
}

#[test]
fn arrows_navigate_and_other_keys_are_blocked_until_the_overlay_closes() {
    let mut keys = Keys::default();
    let (_, action) = keys.handle(KEY_DOWN, key::TAB, CMD);
    let cycle = keys.input(action.unwrap()).unwrap();
    assert_eq!(keys.handle(10, 0, CMD), (true, None));
    keys.set_overlay_open(true);
    keys.acknowledge_cycle(cycle.sequence);
    for (key, direction) in [
        (123, Direction::Left),
        (124, Direction::Right),
        (125, Direction::Down),
        (126, Direction::Up),
    ] {
        for flags in [CMD, CMD | SHIFT, CMD | OTHER_MODIFIERS] {
            assert_eq!(
                keys.handle(10, key, flags),
                (true, Some(Action::Navigate(direction)))
            );
        }
        assert_eq!(keys.handle(11, key, CMD), (true, None));
    }
    for key in [12, 49, 51] {
        assert_eq!(keys.handle(10, key, CMD), (true, None));
        assert_eq!(keys.handle(11, key, CMD), (true, None));
    }
    assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
    keys.set_overlay_open(false);
    assert_eq!(keys.handle(11, 48, 0), (true, None));
    assert_eq!(keys.handle(11, 0, 0), (true, None));
    assert_eq!(keys.handle(10, 0, 0), (false, None));
    assert_eq!(keys.handle(11, 0, 0), (false, None));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
}

#[test]
fn held_keys_keep_their_original_keyup_destination_across_overlay_transitions() {
    let mut keys = Keys::default();
    assert_eq!(keys.handle(10, 0, 0), (false, None));
    keys.handle(10, 48, CMD);
    keys.set_overlay_open(true);
    keys.acknowledge_cycle(keys.latest_cycle);
    assert_eq!(keys.handle(10, 0, CMD), (true, None));
    assert_eq!(keys.handle(11, 0, CMD), (false, None));
    assert_eq!(keys.handle(10, 1, CMD), (true, None));
    keys.set_overlay_open(false);
    assert_eq!(keys.handle(10, 1, CMD), (true, None));
    assert_eq!(keys.handle(11, 1, CMD), (true, None));
    assert_eq!(keys.handle(10, 1, 0), (false, None));
    assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
}

#[test]
fn snapshot_retirement_does_not_lose_a_held_gestures_command_release() {
    let mut keys = Keys::default();
    keys.handle(10, 48, CMD);
    keys.set_overlay_open(true);
    keys.handle(11, 48, CMD);
    assert_eq!(
        keys.handle(10, 50, CMD),
        (
            true,
            Some(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        )
    );
    keys.set_overlay_open(false);
    assert_eq!(keys.handle(11, 50, CMD), (true, None));
    keys.set_overlay_open(true);
    assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
}

#[test]
fn retiring_an_older_snapshot_preserves_a_newly_pressed_gesture() {
    let mut keys = Keys::default();
    let (_, action) = keys.handle(10, 48, CMD);
    let old = keys.input(action.unwrap()).unwrap();
    keys.set_overlay_open(true);
    keys.acknowledge_cycle(old.sequence);
    keys.handle(11, 48, CMD);
    keys.handle(12, 55, 0);
    let (_, action) = keys.handle(10, 48, CMD);
    let new = keys.input(action.unwrap()).unwrap();
    keys.acknowledge_cycle(old.sequence);
    keys.set_overlay_open(false);
    // The old snapshot has closed, but the next gesture has not been prepared.
    assert_eq!(keys.handle(10, 12, CMD), (true, None));
    assert_eq!(keys.handle(11, 12, CMD), (true, None));
    assert_eq!(
        keys.handle(10, 124, CMD),
        (true, Some(Action::Navigate(Direction::Right)))
    );
    assert_eq!(keys.handle(11, 124, CMD), (true, None));
    keys.handle(11, 48, CMD);
    keys.set_overlay_open(true);
    keys.acknowledge_cycle(new.sequence);
    assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
}

#[test]
fn overlapping_shortcuts_keep_their_own_repeat_sequences_across_a_click() {
    for (first, second) in [(key::TAB, key::GRAVE), (key::GRAVE, key::TAB)] {
        let mut keys = Keys::default();
        let press = |keys: &mut Keys, key, flags| {
            let (_, action) = keys.handle(KEY_DOWN, key, flags);
            keys.input(action.unwrap()).unwrap()
        };
        let old = press(&mut keys, first, CMD);
        let click = next_sequence().unwrap();
        let new = press(&mut keys, second, CMD);
        let repeat = press(&mut keys, first, CMD | SHIFT);
        assert_eq!(repeat.sequence, old.sequence);
        keys.cancel_through(click);
        assert_eq!(keys.handle(KEY_DOWN, first, CMD), (true, None));
        assert_eq!(keys.handle(KEY_UP, first, CMD), (true, None));
        assert_eq!(press(&mut keys, second, CMD).sequence, new.sequence);
        assert_eq!(
            keys.handle(FLAGS_CHANGED, 0, 0),
            (false, Some(Action::Commit))
        );
    }
}

#[test]
fn mouse_retirement_discards_held_repeats_but_allows_a_new_press() {
    for forwarded in [false, true] {
        let mut keys = Keys::default();
        if forwarded {
            assert_eq!(keys.handle(10, 48, 0), (false, None));
        }
        let (_, action) = keys.handle(10, 48, CMD);
        let press = keys.input(action.unwrap()).unwrap();
        keys.set_overlay_open(true);
        keys.acknowledge_cycle(press.sequence);
        let click = next_sequence().unwrap();
        let (_, action) = keys.handle(10, 48, CMD);
        let repeat = keys.input(action.unwrap()).unwrap();
        assert!(repeat.sequence <= click);
        keys.cancel_through(click);
        keys.set_overlay_open(false);
        assert_eq!(keys.handle(10, 48, CMD), (true, None));
        assert_eq!(keys.handle(11, 48, CMD), (!forwarded, None));
        assert_eq!(keys.handle(10, 12, CMD), (false, None));
        assert_eq!(keys.handle(11, 12, CMD), (false, None));
        let (_, action) = keys.handle(10, 48, CMD);
        let fresh = keys.input(action.unwrap()).unwrap();
        assert!(fresh.sequence > click);
        keys.acknowledge_cycle(press.sequence);
        assert_eq!(keys.handle(10, 12, CMD), (true, None));
        assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
    }
}

#[test]
fn fresh_press_after_sleep_supersedes_a_missed_release_but_not_a_repeat() {
    let mut keys = Keys::default();
    let (_, action) = keys.handle_event(KEY_DOWN, key::TAB, CMD, false);
    let original = keys.input(action.unwrap()).unwrap();
    keys.cancel_through(original.sequence);
    assert_eq!(
        keys.handle_event(KEY_DOWN, key::TAB, CMD, true),
        (true, None)
    );
    let (absorbed, action) = keys.handle_event(KEY_DOWN, key::TAB, CMD, false);
    assert!(absorbed);
    assert!(keys.input(action.unwrap()).unwrap().sequence > original.sequence);
    assert_eq!(
        keys.handle_event(KEY_UP, key::TAB, CMD, false),
        (true, None)
    );
    assert_eq!(
        keys.handle_event(FLAGS_CHANGED, 55, 0, false),
        (false, Some(Action::Commit))
    );
}

#[test]
fn cancellation_releases_pending_input_but_keeps_consumed_keyups_paired() {
    let mut keys = Keys::default();
    let (_, action) = keys.handle(10, 48, CMD);
    let input = keys.input(action.unwrap()).unwrap();
    assert_eq!(keys.handle(10, 0, CMD), (true, None));
    keys.cancel_through(input.sequence);
    assert_eq!(keys.handle(10, 1, CMD), (false, None));
    assert_eq!(keys.handle(11, 0, CMD), (true, None));
    assert_eq!(keys.handle(11, 48, CMD), (true, None));
    assert_eq!(keys.handle(11, 1, CMD), (false, None));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
}

#[test]
fn delayed_cancellation_does_not_retire_newer_input() {
    let mut keys = Keys::default();
    let (_, action) = keys.handle(10, 48, CMD);
    let old = keys.input(action.unwrap()).unwrap();
    keys.handle(11, 48, CMD);
    keys.handle(12, 55, 0);
    let (_, action) = keys.handle(10, 48, CMD);
    keys.input(action.unwrap()).unwrap();
    keys.cancel_through(old.sequence);
    assert_eq!(keys.handle(10, 0, CMD), (true, None));
    assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
    assert_eq!(keys.handle(11, 48, 0), (true, None));
}

#[test]
fn command_w_is_observed_without_consuming_it_or_its_keyup() {
    let mut keys = Keys::default();
    assert_eq!(
        keys.handle(10, 13, CMD),
        (false, Some(Action::CloseRequested))
    );
    assert_eq!(keys.handle(11, 13, CMD), (false, None));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
    assert_eq!(keys.handle(10, 13, CMD | SHIFT), (false, None));
    assert_eq!(keys.handle(10, 13, CMD | OTHER_MODIFIERS), (false, None));
    keys.handle(10, 48, CMD);
    assert_eq!(keys.handle(10, 13, CMD), (true, None));
}

#[test]
fn command_w_closes_once_per_press_without_ending_the_switch() {
    let mut keys = Keys::default();
    keys.handle(KEY_DOWN, key::TAB, CMD);
    keys.set_overlay_open(true);
    for flags in [0, CMD | SHIFT, CMD | OTHER_MODIFIERS] {
        assert_eq!(
            keys.handle_event(KEY_DOWN, key::W, flags, false),
            (true, None)
        );
        assert_eq!(keys.handle(KEY_UP, key::W, flags), (true, None));
    }
    assert_eq!(keys.handle_event(KEY_DOWN, key::W, CMD, true), (true, None));
    for _ in 0..2 {
        assert_eq!(
            keys.handle_event(KEY_DOWN, key::W, CMD, false),
            (true, Some(Action::CloseSelected))
        );
        assert_eq!(keys.handle_event(KEY_DOWN, key::W, CMD, true), (true, None));
        assert_eq!(keys.handle(KEY_UP, key::W, CMD), (true, None));
    }
    assert_eq!(
        keys.handle(FLAGS_CHANGED, 55, 0),
        (false, Some(Action::Commit))
    );
}
#[test]
fn tap_resuming_during_registered_discovery_waits_for_completion_or_cancel() {
    for cancel in [false, true] {
        let mut keys = Keys::default();
        let cycle = crate::hotkeys::Hotkeys::fixture_registered_cycle();
        keys.sync_progress();
        assert_eq!(keys.handle(KEY_DOWN, 0, 0), (true, None));
        // Carbon, not the resumed tap, owns this gesture's Command release.
        assert_eq!(keys.handle(FLAGS_CHANGED, 55, 0), (false, None));
        if cancel {
            cancel_through(cycle.sequence);
        } else {
            acknowledge_cycle(cycle.sequence);
        }
        keys.sync_progress();
        assert_eq!(keys.handle(KEY_UP, 0, 0), (true, None));
        assert_eq!(keys.handle(KEY_DOWN, 0, 0), (false, None));
    }
}

#[test]
fn return_retires_repeats_without_exposing_typing_during_discovery() {
    let mut keys = Keys::default();
    let (_, action) = keys.handle(KEY_DOWN, key::TAB, CMD);
    let cycle = keys.input(action.unwrap()).unwrap();
    let (_, action) = keys.handle(KEY_DOWN, key::RETURN, CMD);
    let confirm = keys.input(action.unwrap()).unwrap();
    crate::hotkeys::Hotkeys::finish_fixture_input(confirm);
    assert!(cycle.is_cancelled());
    keys.sync_progress();
    assert_eq!(keys.handle(KEY_UP, key::RETURN, CMD), (true, None));
    assert_eq!(keys.handle(KEY_DOWN, 0, 0), (true, None));
    assert_eq!(
        keys.handle(KEY_DOWN, key::ESCAPE, 0),
        (true, Some(Action::Cancel))
    );
    let cancel = keys.input(Action::Cancel).unwrap();
    crate::hotkeys::Hotkeys::finish_fixture_input(cancel);
    keys.sync_progress();
    assert_eq!(keys.handle(KEY_UP, 0, 0), (true, None));
    assert_eq!(keys.handle(KEY_DOWN, 0, 0), (false, None));
}

#[test]
fn early_command_release_keeps_typing_blocked_until_preparation_finishes() {
    for shortcut in [key::TAB, key::GRAVE] {
        for cancelled in [false, true] {
            let mut keys = Keys::default();
            let (_, action) = keys.handle(KEY_DOWN, shortcut, CMD);
            let cycle = keys.input(action.unwrap()).unwrap();
            assert_eq!(keys.handle(KEY_UP, shortcut, CMD), (true, None));
            assert_eq!(
                keys.handle(FLAGS_CHANGED, 55, 0),
                (false, Some(Action::Commit))
            );
            assert_eq!(keys.handle(KEY_DOWN, 0, 0), (true, None));
            if cancelled {
                keys.cancel_through(cycle.sequence);
            } else {
                keys.acknowledge_cycle(cycle.sequence);
            }
            assert_eq!(keys.handle(KEY_UP, 0, 0), (true, None));
            assert_eq!(keys.handle(KEY_DOWN, 0, 0), (false, None));
            assert_eq!(keys.handle(KEY_UP, 0, 0), (false, None));
        }
    }
}

#[test]
fn quick_press_release_and_keyup_are_paired() {
    let mut keys = Keys::default();
    assert_eq!(
        keys.handle(10, 48, CMD),
        (
            true,
            Some(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        )
    );
    assert_eq!(keys.handle(12, 55, 0), (false, Some(Action::Commit)));
    assert_eq!(keys.handle(11, 48, 0), (true, None));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
}

#[test]
fn escape_never_commits_and_other_shortcuts_pass_through() {
    let mut keys = Keys::default();
    assert_eq!(keys.handle(10, 48, CMD | OTHER_MODIFIERS), (false, None));
    assert_eq!(
        keys.handle(10, 50, CMD | SHIFT),
        (
            true,
            Some(Action::Cycle(Mode::AppWindows, CycleDirection::Reverse))
        )
    );
    assert_eq!(keys.handle(10, 53, CMD), (true, Some(Action::Cancel)));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
    assert_eq!(keys.handle(11, 53, 0), (true, None));
}

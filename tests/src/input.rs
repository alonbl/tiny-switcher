use super::*;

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
    assert_eq!(keys.handle(10, 13, CMD), (true, None));
}

#[test]
fn arrows_navigate_and_other_keys_are_blocked_until_the_overlay_closes() {
    let mut keys = Keys::default();
    keys.handle(10, 48, CMD);
    assert_eq!(keys.handle(10, 0, CMD), (true, None));
    keys.set_overlay_open(true);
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
    for key in [12, 13, 49, 51] {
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
    assert_eq!(keys.handle(10, 0, CMD), (true, None));
    assert_eq!(keys.handle(11, 0, CMD), (false, None));
    assert_eq!(keys.handle(10, 1, CMD), (true, None));
    keys.set_overlay_open(false);
    assert_eq!(keys.handle(10, 1, CMD), (true, None));
    assert_eq!(keys.handle(11, 1, CMD), (true, None));
    assert_eq!(keys.handle(10, 1, 0), (false, None));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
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
fn quick_press_release_and_keyup_are_paired() {
    let mut keys = Keys::default();
    assert_eq!(
        keys.handle(10, 48, CMD),
        (true, Some(Action::Cycle(Mode::AllWindows, false)))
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
        (true, Some(Action::Cycle(Mode::AppWindows, true)))
    );
    assert_eq!(keys.handle(10, 53, CMD), (true, Some(Action::Cancel)));
    assert_eq!(keys.handle(12, 55, 0), (false, None));
    assert_eq!(keys.handle(11, 53, 0), (true, None));
}

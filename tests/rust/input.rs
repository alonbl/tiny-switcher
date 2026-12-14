use super::*;

#[test]
fn mouse_pinned_overlay_accepts_escape_and_return_after_command_release() {
    let mut keys = Keys {
        overlay_open: true,
        ..Keys::default()
    };
    assert_eq!(keys.handle(10, 53, 0), (true, Some(Action::Cancel)));
    assert_eq!(keys.handle(11, 53, 0), (true, None));
    assert_eq!(keys.handle(10, 36, 0), (true, Some(Action::Confirm)));
    assert_eq!(keys.handle(11, 36, 0), (true, None));
    assert_eq!(keys.handle(10, 13, CMD), (false, None));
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
    assert_eq!(keys.handle(10, 13, CMD), (false, None));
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

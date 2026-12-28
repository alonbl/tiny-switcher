use super::*;

#[test]
fn adopting_an_ax_element_requires_a_successfully_configured_timeout() {
    let raw = unsafe { AXUIElementCreateApplication(std::process::id() as i32) };
    assert!(!raw.is_null());
    assert!(
        Element::with_timeout(OwnedCf(raw.cast()), -1.0)
            .err()
            .unwrap()
            .to_string()
            .contains("set AX timeout")
    );
}

#[test]
fn input_arriving_during_focus_preparation_prevents_fronting_and_key_events() {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let allowed = || Ok(receiver.try_recv().is_err());
    assert!(allowed().unwrap());
    sender.send(crate::Event::UserInteraction).unwrap();
    let activated = crate::native::activation::activate_if_allowed(
        WindowKey { pid: 1, id: 456 },
        allowed,
        || panic!("fronted a cancelled target"),
        |_| panic!("posted a cancelled key-window event"),
    )
    .unwrap();
    assert!(!activated);
}

#[test]
fn key_window_events_are_paired_and_do_not_click_window_content() {
    let key = WindowKey { pid: 1, id: 456 };
    let mut records = Vec::new();
    make_key_window(key, |record| {
        records.push(*record);
        0
    })
    .unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!((records[0][0x08], records[1][0x08]), (1, 2));
    for record in &records {
        assert_eq!(
            u32::from_ne_bytes(record[0x3c..0x40].try_into().unwrap()),
            key.id,
        );
        for offset in [0x10, 0x18, 0x20, 0x28] {
            let coordinate = f64::from_ne_bytes(record[offset..offset + 8].try_into().unwrap());
            assert!(coordinate.is_finite() && coordinate > 100_000.0);
        }
        assert!(record[0xf8..].iter().all(|byte| *byte == 0));
    }
    records[0][0x08] = records[1][0x08];
    assert_eq!(records[0], records[1]);
}

#[test]
fn key_window_post_errors_still_release_the_click_and_fail_explicitly() {
    for statuses in [[1, 0], [0, 1], [1, 2]] {
        let mut events = Vec::new();
        let result = make_key_window(WindowKey { pid: 1, id: 456 }, |record| {
            events.push(record[0x08]);
            statuses[events.len() - 1]
        });
        assert_eq!(events, [1, 2]);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("PID 1 window 456"));
        assert!(error.contains(&format!("down={}, up={}", statuses[0], statuses[1])));
    }
}

#[test]
fn accessibility_setup_precedes_optional_input_monitoring() {
    for (accessibility, listen_access, tap_unavailable, expected) in [
        (false, false, false, Some(Permission::Accessibility)),
        (false, true, false, Some(Permission::Accessibility)),
        (true, false, false, None),
        (true, true, false, None),
        (true, false, true, Some(Permission::InputMonitoring)),
        (true, true, true, None),
    ] {
        let permissions = Permissions {
            accessibility,
            listen_access,
        };
        assert_eq!(permissions.missing_permission(tap_unavailable), expected);
        assert_eq!(
            permissions.missing_message(tap_unavailable).is_some(),
            expected.is_some()
        );
    }
    let missing = Permissions {
        accessibility: false,
        listen_access: false,
    };
    assert!(
        missing
            .missing_message(false)
            .unwrap()
            .contains("\"Allow control of this Mac...\"")
    );
}

#[test]
fn only_addressable_regular_apps_enter_the_switcher() {
    let pids: Vec<_> = [(0, -1), (0, 42), (1, 43), (0, 0), (0, 44)]
        .into_iter()
        .filter_map(|(policy, pid)| crate::native::applications::regular_pid(policy, pid))
        .collect();
    assert_eq!(pids, [42, 44]);
}

#[test]
fn finder_desktop_without_a_window_id_still_switches_to_the_previous_app() {
    let mut history = History::default();
    history.observe(2, Some(20));
    history.observe(1, Some(10));
    let desktop = focused_window_id(
        1,
        Err(crate::native::ax_result(kAXErrorFailure, "resolve WindowServer ID").unwrap_err()),
    )
    .unwrap();
    history.observe(1, desktop);
    assert_eq!(history.current_window(1), None);
    let mut entries = vec![
        Entry {
            pid: 1,
            window_id: None,
            title: "Finder".into(),
            app_name: "Finder".into(),
            minimized: false,
            closed: false,
            fullscreen: None,
        },
        Entry {
            pid: 2,
            window_id: Some(20),
            title: "Previous window".into(),
            app_name: "Other app".into(),
            minimized: false,
            closed: false,
            fullscreen: None,
        },
    ];
    history.order(&mut entries, Some((1, desktop)));
    let session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Present,
    )
    .unwrap();
    assert_eq!(session.entries[session.selected].window_id, Some(20));

    let reopened = focused_window_id(1, Ok(11));
    history.observe(1, reopened.unwrap());
    assert_eq!(history.current_window(1), Some(11));
}

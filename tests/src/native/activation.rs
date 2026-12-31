use super::*;

#[test]
fn permission_reset_is_app_scoped_and_reports_refusal() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};

    for code in [0, 1] {
        let result = Permissions::reset(|command| {
            assert_eq!(command.get_program(), "/usr/bin/tccutil");
            assert!(
                command
                    .get_args()
                    .eq(["reset", "All", "local.tiny-switcher"])
            );
            Ok(Output {
                status: ExitStatus::from_raw(code << 8),
                stdout: vec![],
                stderr: b"Fixture refusal".to_vec(),
            })
        });
        if code == 0 {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().to_string().contains("Fixture refusal"));
        }
    }
}

#[test]
fn only_an_overlapping_foreign_window_above_the_visible_target_needs_a_raise() {
    use crate::native::inventory::covered_in_order;
    use core_graphics::geometry::{CGPoint, CGRect, CGSize};
    let target = WindowKey { pid: 42, id: 10 };
    let other = WindowKey { pid: 43, id: 20 };
    let rect = |x| CGRect::new(&CGPoint::new(x, 0.), &CGSize::new(100., 100.));
    let selected = (target, rect(0.));
    let overlapping = (other, rect(-50.));
    assert!(covered_in_order(target, &[overlapping, selected]));
    assert!(!covered_in_order(target, &[selected, overlapping]));
    assert!(!covered_in_order(target, &[overlapping]));
    assert!(!covered_in_order(target, &[(other, rect(101.)), selected]));
    assert!(!covered_in_order(
        target,
        &[(WindowKey { id: 11, ..target }, rect(0.)), selected]
    ));
}

#[test]
fn unclassified_window_server_siblings_block_key_requests_until_resolved() {
    let mut tracker = Tracker::default();
    let pid = std::process::id() as i32;
    tracker.fixture_windows();
    tracker.apps.get_mut(&pid).unwrap().windows_readable = true;
    let sibling = WindowKey { pid, id: 30 };
    tracker.replace_inventory(Inventory {
        live: HashSet::from([WindowKey { pid, id: 10 }, sibling]),
        candidates: HashMap::from([(pid, HashSet::from([10, 30]))]),
    });
    let target = WindowKey { pid, id: 10 };
    assert!(tracker.allows_key_request(pid, [target]));
    assert!(!tracker.allows_key_request(pid, [target, sibling]));
    tracker.closed_windows.insert(sibling);
    assert!(tracker.allows_key_request(pid, [target, sibling]));
}

#[test]
fn inventory_notification_blocks_key_requests_until_the_refresh_finishes() {
    let mut tracker = Tracker::default();
    let pid = std::process::id() as i32;
    tracker.fixture_windows();
    tracker.apps.get_mut(&pid).unwrap().windows_readable = true;
    tracker.queue_periodic(pid);
    assert!(tracker.apps[&pid].allows_key_request());
    tracker.queue_refresh(pid);
    assert!(!tracker.apps[&pid].allows_key_request());
    tracker.fixture_finish_enumeration(pid, true);
    assert!(tracker.apps[&pid].allows_key_request());
}

#[test]
fn key_requests_exclude_unresolved_inventories_and_sibling_dialogs() {
    let mut app = tracked_app();
    app.adopt(vec![cached_window(10, "Main"), cached_window(20, "Other")]);
    assert!(!app.allows_key_request());
    app.initializing = false;
    assert!(!app.allows_key_request());
    app.windows_readable = true;
    assert!(app.allows_key_request());
    let mut dialog = cached_window(20, "Dialog");
    dialog.standard = false;
    app.adopt(vec![dialog]);
    assert!(!app.allows_key_request());
}

#[test]
fn key_request_targets_only_the_selected_window_and_always_releases() {
    let key = WindowKey { pid: 42, id: 1234 };
    for statuses in [[0, 0], [1, 0], [0, 1], [1, 2]] {
        let mut records = Vec::new();
        let result = crate::native::activation::make_key_window(key, |record| {
            records.push(*record);
            statuses[records.len() - 1]
        });
        assert_eq!(result.is_ok(), statuses == [0, 0]);
        assert_eq!(records.len(), 2);
        assert_eq!((records[0][8], records[1][8]), (1, 2));
        for record in records {
            assert_eq!(
                u32::from_ne_bytes(record[0x3c..0x40].try_into().unwrap()),
                key.id
            );
            for offset in [0x10, 0x18, 0x20, 0x28] {
                let point = f64::from_ne_bytes(record[offset..offset + 8].try_into().unwrap());
                assert!(point.is_finite() && point > 100_000.);
            }
        }
    }
}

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
fn input_arriving_during_focus_preparation_prevents_fronting() {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    let allowed = || Ok(receiver.try_recv().is_err());
    assert!(allowed().unwrap());
    sender.send(crate::Event::UserInteraction).unwrap();
    let activated = crate::native::activation::activate_if_allowed(
        WindowKey { pid: 1, id: 456 },
        allowed,
        || panic!("fronted a cancelled target"),
    )
    .unwrap();
    assert!(!activated);
}

#[test]
fn rejected_window_activation_reports_the_target_and_status() {
    let error = crate::native::activation::activate_if_allowed(
        WindowKey { pid: 1, id: 456 },
        || Ok(true),
        || -42,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("PID 1 window 456"));
    assert!(error.contains("-42"));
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
fn workspace_process_ids_exclude_missing_and_zero_identifiers() {
    let pids: Vec<_> = [-1, 42, 0, 44]
        .into_iter()
        .filter_map(crate::native::applications::valid_pid)
        .collect();
    assert_eq!(pids, [42, 44]);
}

#[test]
fn finder_desktop_without_a_window_id_still_switches_to_the_previous_app() {
    let mut history = History::default();
    history.observe(2, Some(20));
    history.observe(1, Some(10));
    let desktop = classify_focus(
        Err(crate::native::ax_result(kAXErrorFailure, "resolve WindowServer ID").unwrap_err()),
        || Ok(true),
    )
    .unwrap()
    .window_id();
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

    let reopened = classify_focus(Ok(11), || Ok(true));
    history.observe(1, reopened.unwrap().window_id());
    assert_eq!(history.current_window(1), Some(11));
}

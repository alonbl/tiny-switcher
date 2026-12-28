use super::*;

#[test]
fn membership_sync_retires_departed_apps_and_preserves_queued_survivors() {
    let mut tracker = Tracker::default();
    let info = |pid| AppInfo {
        pid,
        ..tracked_app().info
    };
    assert!(
        tracker
            .synchronize_apps(vec![info(1), info(2), info(3)])
            .is_empty()
    );
    tracker.prioritize_startup(3);
    for pid in 1..=3 {
        let key = WindowKey { pid, id: 10 };
        tracker.reconciliation.push_back((key, Check::Live));
        tracker
            .metadata_retries
            .insert(key, (Instant::now(), Change::State));
    }
    let removed = tracker.synchronize_apps(vec![info(4), info(2), info(5)]);
    assert_eq!(HashSet::from_iter(removed), HashSet::from([1, 3]));
    assert_eq!(tracker.applications, [2, 4, 5]);
    assert!(tracker.startup_priority.is_none());
    let surviving = WindowKey { pid: 2, id: 10 };
    assert_eq!(tracker.reconciliation, [(surviving, Check::Live)]);
    assert_eq!(
        tracker.metadata_retries.keys().copied().collect::<Vec<_>>(),
        [surviving]
    );
}

#[test]
fn missing_foreground_window_promotes_a_periodic_pass_without_restarting_it() {
    let mut tracker = Tracker::default();
    tracker.fixture_windows();
    let pid = std::process::id() as i32;
    tracker.queue_periodic(pid);
    let app = tracker.apps.get_mut(&pid).unwrap();
    app.windows_readable = true;
    app.task.as_mut().unwrap().stage = AppStage::Focus;

    tracker.ensure_window_enumeration(pid);
    assert_eq!(tracker.applications.pop_front(), Some(pid));
    tracker.step_app(pid, Instant::now());
    assert!(tracker.is_reconciling());
    let task = tracker.apps.get_mut(&pid).unwrap().task.as_mut().unwrap();
    assert!(matches!(task.stage, AppStage::Enumerate));
    task.cursor = WindowElements::Done(true);
    tracker.ensure_window_enumeration(pid);
    assert_eq!(tracker.applications.pop_front(), Some(pid));
    tracker.step_app(pid, Instant::now());
    assert!(!tracker.enumerating(pid));
    assert!(!tracker.is_reconciling());
}

#[test]
fn foreground_refresh_shares_turns_and_releases_priority_on_completion() {
    let mut tracker = Tracker::default();
    tracker.fixture_windows();
    let pid = std::process::id() as i32;
    for other in [pid + 1, pid + 2] {
        let mut app = tracked_app();
        app.info.pid = other;
        tracker.apps.insert(other, app);
        tracker.queue_refresh(other);
    }
    tracker.ensure_window_enumeration(pid);
    for expected in [pid, pid + 1, pid, pid + 2] {
        tracker.prioritize_enumeration(pid);
        assert_eq!(tracker.applications.pop_front(), Some(expected));
        tracker.requeue_app(expected);
    }
    assert_eq!(tracker.applications.pop_front(), Some(pid));
    let task = tracker.apps.get_mut(&pid).unwrap().task.as_mut().unwrap();
    task.stage = AppStage::Enumerate;
    task.cursor = WindowElements::Done(true);
    tracker.step_app(pid, Instant::now());
    assert!(tracker.startup_priority.is_none());
    assert_eq!(tracker.applications, [pid + 1, pid + 2]);
}

#[test]
fn startup_priority_ends_on_the_first_completion_even_if_incomplete() {
    for complete in [true, false] {
        let mut tracker = Tracker::default();
        let mut background = tracked_app();
        background.info.pid += 1;
        let pid = background.info.pid - 1;
        tracker.apps.insert(pid + 1, background);
        tracker.queue_refresh(pid + 1);
        tracker.fixture_initializing();
        assert!(tracker.initializing(pid));
        tracker.prioritize_startup(pid);
        assert_eq!(tracker.applications.pop_front(), Some(pid));
        let task = tracker.apps.get_mut(&pid).unwrap().task.as_mut().unwrap();
        task.stage = AppStage::Enumerate;
        task.cursor = WindowElements::Done(complete);
        tracker.step_app(pid, Instant::now());
        assert!(!tracker.initializing(pid));
        assert!(tracker.initializing(pid + 1));
        assert_eq!(tracker.app_windows_closed(pid), complete);
        tracker.queue_refresh(pid);
        tracker.prioritize_startup(pid);
        assert_eq!(tracker.applications.front(), Some(&(pid + 1)));
    }
}

#[test]
fn only_a_complete_empty_list_confirms_closure() {
    for (present, failed, expected) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut tracker = Tracker::default();
        let app = tracked_app();
        let pid = app.info.pid;
        tracker.apps.insert(pid, app);
        tracker.queue_refresh(pid);
        let task = tracker.apps.get_mut(&pid).unwrap().task.as_mut().unwrap();
        task.stage = AppStage::Enumerate;
        task.cursor = WindowElements::Done(present);
        task.failed = failed;
        tracker.step_app(pid, Instant::now());
        assert_eq!(tracker.app_windows_closed(pid), expected);
    }
}

#[test]
fn fresh_metadata_retires_an_older_enumeration_read_of_the_same_handle() {
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let mut update = cached_window(10, "Older");
    let key = update.key;
    app.adopt(vec![update.clone()]);
    app.task = Some(AppTask {
        reading: Some(WindowRead::Fullscreen(update.clone())),
        ..Default::default()
    });
    tracker.apps.insert(key.pid, app);
    update.title = "Newer".into();
    tracker.refresh_changed_window(key, Change::Document, Instant::now(), Ok(Some(update)));
    let task = tracker
        .apps
        .get_mut(&key.pid)
        .unwrap()
        .task
        .as_mut()
        .unwrap();
    assert!(task.reading.is_none());
    let duplicate = WindowRead::Title(cached_window(10, "Duplicate").element, key.id);
    task.accept_read(key.pid, Ok(std::ops::ControlFlow::Continue(duplicate)))
        .unwrap();
    assert!(task.reading.is_none());
    assert_eq!(tracker.window(key).unwrap().title, "Newer");
}

#[test]
fn enumeration_skips_duplicate_metadata_only_after_a_successful_read() {
    use std::ops::ControlFlow::{Break, Continue};
    let window = cached_window(10, "First");
    let pid = window.key.pid;
    let mut task = AppTask::default();
    let identified = |id| Ok(Continue(WindowRead::Title(window.element.clone(), id)));
    task.accept_read(pid, identified(10)).unwrap();
    assert!(task.reading.take().is_some());
    assert!(
        task.accept_read(pid, Err(anyhow::anyhow!("title failed")))
            .is_err()
    );
    task.accept_read(pid, identified(10)).unwrap();
    assert!(task.reading.take().is_some());
    assert!(
        task.accept_read(pid, Ok(Break(window.clone())))
            .unwrap()
            .is_some()
    );
    task.accept_read(pid, identified(10)).unwrap();
    assert!(task.reading.is_none());
    task.accept_read(pid, identified(11)).unwrap();
    assert!(task.reading.is_some());
}

#[test]
fn failed_application_keeps_unknown_placeholder_and_retries_even_if_observer_fails() {
    let now = Instant::now();
    let mut tracker = Tracker::default();
    let app = tracked_app();
    let pid = app.info.pid;
    tracker.apps.insert(pid, app);
    let mut task = AppTask::default();
    assert!(
        task.step(
            tracker.apps.get_mut(&pid).unwrap(),
            now,
            |_| bail!("timeout"),
            |_, _| unreachable!()
        )
        .is_err()
    );
    assert!(!tracker.app_windows_closed(pid));
    let tracked = tracker.apps.get_mut(&pid).unwrap();
    assert!(
        task.step(
            tracked,
            now + Duration::from_secs(1),
            |_| unreachable!(),
            |_, _| unreachable!()
        )
        .unwrap()
        .is_break()
    );
    let due = now + Duration::from_secs(2);
    assert!(
        task.step(tracked, due, Element::application, |_, _| unreachable!())
            .unwrap()
            .is_continue()
    );
    assert!(
        task.step(
            tracked,
            due,
            |_| unreachable!(),
            |_, retry| {
                assert!(retry);
                bail!("observer unavailable")
            }
        )
        .unwrap()
        .is_continue()
    );
    assert!(
        task.step(tracked, due, |_| unreachable!(), |_, _| unreachable!())
            .unwrap()
            .is_continue()
    );
    assert!(matches!(task.stage, AppStage::Focus));
    assert!(
        task.step(tracked, due, |_| unreachable!(), |_, _| unreachable!())
            .unwrap()
            .is_continue()
    );
    assert!(matches!(task.stage, AppStage::Enumerate));
    tracked.adopt(vec![cached_window(42, "Available")]);
    task.cursor = WindowElements::Done(true);
    assert!(
        task.step(tracked, due, |_| unreachable!(), |_, _| unreachable!())
            .unwrap()
            .is_break()
    );
    assert!(tracked.windows_readable);
    assert_eq!(tracked.retry_at, Some(due + Duration::from_secs(2)));
    assert_eq!(tracked.windows.len(), 1);
}

#[test]
fn inventory_recovery_enumerates_even_a_previously_readable_application() {
    let mut app = tracked_app();
    app.windows_readable = true;
    let mut task = AppTask {
        stage: AppStage::Focus,
        ..Default::default()
    };
    task.recover_inventory();
    assert!(
        task.step(
            &mut app,
            Instant::now(),
            |_| unreachable!(),
            |_, _| unreachable!()
        )
        .unwrap()
        .is_continue()
    );
    assert!(matches!(task.stage, AppStage::Enumerate));
    assert!(task.repeat.is_none());
}

#[test]
fn known_focus_coalesces_but_new_windows_require_enumeration() {
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let window = cached_window(1, "Focused");
    let key = window.key;
    app.adopt(vec![window]);
    tracker.apps.insert(key.pid, app);
    assert!(!tracker.queue_focused(key.pid, None));
    assert!(!tracker.queue_focused(key.pid, Some(2)));
    assert!(tracker.queue_focused(key.pid, Some(1)));
    assert!(tracker.queue_focused(key.pid, Some(1)));
    assert_eq!(observers::next_changed(), Some((key, Change::Revalidate)));
    assert_eq!(observers::next_changed(), None);
}

#[test]
fn close_confirmation_does_not_wait_for_an_unrelated_application() {
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let window = cached_window(10, "Closing");
    let key = window.key;
    app.adopt(vec![window]);
    tracker.apps.insert(key.pid, app);
    tracker.reconciliation.push_back((
        WindowKey {
            pid: key.pid + 1,
            id: 2,
        },
        Check::Live,
    ));
    tracker.prioritize_close(key.pid);
    assert!(tracker.reconciling_pid(key.pid));
    assert_eq!(tracker.reconciliation.pop_front(), Some((key, Check::Live)));
    assert!(!tracker.reconciling_pid(key.pid));
    assert!(tracker.is_reconciling());
}

#[test]
fn close_confirmation_waits_for_a_fresh_complete_list_not_an_older_pass() {
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let pid = app.info.pid;
    app.windows_readable = true;
    tracker.apps.insert(pid, app);
    tracker.queue_refresh(pid);
    let task = tracker.apps.get_mut(&pid).unwrap().task.as_mut().unwrap();
    task.stage = AppStage::Enumerate;
    task.cursor = WindowElements::Done(true);
    tracker.queue_close_confirmation(pid);
    let now = Instant::now();
    assert_eq!(tracker.applications.pop_front(), Some(pid));
    tracker.step_app(pid, now);
    assert!(tracker.enumerating(pid));
    let task = tracker.apps[&pid].task.as_ref().unwrap();
    assert_eq!(task.reason, EnumerationReason::CloseConfirmation);
    assert!(matches!(task.cursor, WindowElements::List));
    tracker.fixture_finish_enumeration(pid, false);
    assert!(!tracker.enumerating(pid));
    assert!(!tracker.app_windows_closed(pid));
}
#[test]
fn app_recency_requires_one_tracked_window_matching_the_only_visible_surface() {
    let mut tracker = Tracker::default();
    tracker.fixture_windows();
    let pid = std::process::id() as i32;
    assert_eq!(
        tracker
            .visible_representative_with(pid, || panic!("ambiguous app"))
            .unwrap(),
        None
    );
    let key = WindowKey { pid, id: 10 };
    tracker.fixture_close_source(key);
    for (ids, expected) in [
        (vec![], None),
        (vec![20], None),
        (vec![20, 10], None),
        (vec![10], Some(key)),
    ] {
        let mut inventory = Inventory::default();
        inventory.candidates.insert(pid, ids.into_iter().collect());
        assert_eq!(
            tracker
                .visible_representative_with(pid, || Ok(inventory))
                .unwrap(),
            expected
        );
    }
}

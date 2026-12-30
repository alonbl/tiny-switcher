use super::*;

#[test]
fn keyed_cursor_survives_removals_rediscovery_and_missing_targets() {
    let mut windows = cache(vec![
        cached_window(1, "A"),
        cached_window(2, "B"),
        cached_window(3, "C"),
    ]);
    let first = windows[0].key;
    let last = windows[2].key;
    assert_eq!(
        retain_live_window(&mut windows, first, false, |_| Ok(false)),
        RefreshOutcome::Closed
    );
    assert_eq!(
        retain_live_window(&mut windows, first, false, |_| unreachable!()),
        RefreshOutcome::Missing
    );
    merge_windows(
        &mut windows,
        vec![cached_window(3, "Moved"), cached_window(1, "New")],
    );
    assert_eq!(windows.len(), 3);
    assert_eq!(windows.by_key(first).unwrap().title, "New");
    assert_eq!(windows.by_key(last).unwrap().title, "Moved");
    assert_eq!(
        retain_live_window(&mut windows, last, true, |_| bail!("timeout")),
        RefreshOutcome::Failed
    );
    assert_eq!(
        retain_live_window(&mut windows, last, true, |_| Ok(false)),
        RefreshOutcome::Retired
    );
    assert!(windows.by_key(last).is_none());
    assert_eq!(windows.by_key(first).unwrap().title, "New");
}

#[test]
fn history_excludes_closed_surfaces_still_in_inventory() {
    let mut tracker = Tracker::default();
    let key = WindowKey { pid: 1, id: 2 };
    tracker.inventory.live.insert(key);
    assert!(tracker.live_windows().contains(&key));
    tracker.closed_windows.insert(key);
    assert!(!tracker.live_windows().contains(&key));
}

#[test]
fn revision_tracks_visible_changes_independently_of_browser_revalidation() {
    let now = Instant::now();
    let mut tracker = Tracker::default();
    tracker.fixture_windows();
    let pid = std::process::id() as i32;
    tracker.apps.get_mut(&pid).unwrap().info.browser = Some(Browser::Firefox);
    let key = WindowKey { pid, id: 10 };
    let start = tracker.revision();
    tracker.queue_browser_documents(None);
    let target = tracker
        .next_browser_document(Instant::now(), None)
        .0
        .unwrap();
    assert!(tracker.finish_browser_document(target, Ok(Some("https://example.test/".into())), now));
    assert!(
        tracker.apps[&pid]
            .windows
            .by_key(target.key)
            .unwrap()
            .page_id
            .is_some()
    );
    assert_eq!(tracker.revision(), start);
    assert!(tracker.refresh_changed_window(
        key,
        Change::Document,
        now,
        Ok(Some(cached_window(10, "A")))
    ));
    assert_eq!(tracker.revision(), start);
    let mut minimized = cached_window(10, "A");
    minimized.minimized = true;
    assert!(!tracker.refresh_changed_window(key, Change::State, now, Ok(Some(minimized.clone()))));
    let after_minimize = tracker.revision();
    assert_ne!(after_minimize, start);
    assert!(!tracker.refresh_changed_window(key, Change::State, now, Ok(Some(minimized.clone()))));
    assert_eq!(tracker.revision(), after_minimize);
    minimized.title = "New".into();
    assert!(tracker.refresh_changed_window(key, Change::State, now, Ok(Some(minimized))));
    let after_title = tracker.revision();
    assert_ne!(after_title, after_minimize);
    assert!(tracker.refresh_changed_window(key, Change::Document, now, Ok(None)));
    let after_close = tracker.revision();
    assert_ne!(after_close, after_title);
    tracker.queue_refresh(pid);
    tracker.remove_app(pid);
    assert_ne!(tracker.revision(), after_close);
    assert!(tracker.next_work(now).is_none());
}

#[test]
fn quit_requires_fresh_empty_accessibility_and_window_server_inventories() {
    let pid = std::process::id() as i32;
    let mut tracker = Tracker::default();
    tracker.fixture_windowless(pid, None);
    assert!(
        tracker
            .confirm_windowless_with(pid, || Ok(true), || Ok(Inventory::default()))
            .unwrap()
    );
    tracker.queue_refresh(pid);
    assert!(tracker.app_windows_closed(pid));
    assert!(
        !tracker
            .confirm_windowless_with(pid, || Ok(false), || panic!("AX found a window"))
            .unwrap()
    );
    assert!(
        tracker
            .confirm_windowless_with(pid, || bail!("AX timeout"), || unreachable!())
            .is_err()
    );
    assert!(
        !tracker
            .confirm_windowless_with(
                pid,
                || Ok(true),
                || {
                    let mut inventory = Inventory::default();
                    inventory.candidates.insert(pid, HashSet::from([42]));
                    Ok(inventory)
                }
            )
            .unwrap()
    );
    assert!(!tracker.app_windows_closed(pid));
}

#[test]
fn inventory_dirties_only_changed_windowless_status() {
    let mut app = tracked_app();
    let pid = app.info.pid;
    app.windows_readable = true;
    let mut tracker = Tracker::default();
    tracker.apps.insert(pid, app);
    let before = tracker.revision();
    assert!(tracker.app_windows_closed(pid));
    for id in [1, 2] {
        let mut inventory = Inventory::default();
        inventory.candidates.insert(pid, HashSet::from([id]));
        tracker.replace_inventory(inventory);
        assert!(!tracker.app_windows_closed(pid));
        assert_eq!(tracker.revision(), before + 1);
    }
}

#[test]
fn failed_title_update_retries_without_another_notification() {
    let now = Instant::now();
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let old = cached_window(1, "Before");
    let key = old.key;
    app.adopt(vec![old]);
    tracker.apps.insert(key.pid, app);
    tracker
        .metadata_retries
        .insert(key, (now, Change::Document));
    tracker.refresh_changed_window(key, Change::Document, now, Err(anyhow::anyhow!("timeout")));
    assert!(tracker.next_work(now + Duration::from_secs(1)).is_none());
    assert_eq!(tracker.apps[&key.pid].windows[0].title, "Before");
    let due = now + Duration::from_secs(2);
    let Some(Work::Metadata(key, change, ReadLane::Retry)) = tracker.next_work(due) else {
        panic!("missing retry")
    };
    tracker.refresh_changed_window(key, change, due, Ok(Some(cached_window(1, "After"))));
    assert_eq!(tracker.apps[&key.pid].windows[0].title, "After");
    assert!(tracker.metadata_retries.is_empty());
}

#[test]
fn failed_title_read_keeps_the_window_and_retries_until_readable() {
    let now = Instant::now();
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let element = cached_window(1, "Document").element;
    let window = Window::from_read(
        &app.info,
        element,
        1,
        Err(anyhow::anyhow!("timeout")),
        false,
    );
    let key = window.key;
    app.adopt(vec![window.clone()]);
    tracker.apps.insert(key.pid, app);
    tracker.subscribe_new(key, now);
    assert!(
        tracker
            .window(key)
            .unwrap()
            .title
            .contains("Title unavailable")
    );
    let due = now + Duration::from_secs(2);
    assert!(matches!(
        tracker.next_work(due),
        Some(Work::Metadata(_, Change::State, ReadLane::Retry))
    ));
    tracker.refresh_changed_window(key, Change::State, due, Ok(Some(window)));
    assert!(tracker.metadata_retries.contains_key(&key));
    tracker.refresh_changed_window(
        key,
        Change::State,
        due,
        Ok(Some(cached_window(1, "Document"))),
    );
    assert_eq!(tracker.window(key).unwrap().title, "Document");
    assert!(tracker.metadata_retries.is_empty());
}

#[test]
fn unavailable_titles_preserve_the_last_readable_title() {
    let mut original = cached_window(1, "Document");
    let mut update = cached_window(1, "Title unavailable");
    update.title_available = false;
    replace_window(&mut original, update, Change::Document);
    assert_eq!(original.title, "Document");
    replace_window(
        &mut original,
        cached_window(1, "Untitled window"),
        Change::Document,
    );
    assert_eq!(original.title, "Untitled window");
}

#[test]
fn window_retry_follows_the_handle_until_closure_or_sleep_recovery() {
    let now = Instant::now();
    let mut app = tracked_app();
    let pid = app.info.pid;
    let mut subscriptions = observers::Subscriptions::window(now);
    subscriptions.retry(pid, now, |name| {
        if name == "AXTitleChanged" {
            kAXErrorCannotComplete
        } else {
            kAXErrorSuccess
        }
    });
    let mut first = cached_window(10, "Before");
    first.subscriptions = Some(subscriptions);
    app.adopt(vec![first]);
    app.adopt(vec![cached_window(10, "After")]);
    let pending = app.windows.items[0].subscriptions.as_mut().unwrap();
    pending.retry(pid, now + Duration::from_millis(1999), |_| {
        panic!("early retry")
    });
    let mut calls = Vec::new();
    assert!(pending.retry(pid, now + Duration::from_secs(2), |name| {
        calls.push(name.to_owned());
        kAXErrorNotificationAlreadyRegistered
    }));
    assert_eq!(calls, ["AXTitleChanged"]);
    pending.retry(pid, now + Duration::from_secs(4), |_| {
        panic!("duplicate retry")
    });
    let mut tracker = Tracker::default();
    tracker.apps.insert(pid, app);
    tracker.resume();
    let app = tracker.apps.get_mut(&pid).unwrap();
    assert!(app.windows[0].subscriptions.is_none());
    app.windows.items[0].subscriptions = Some(observers::Subscriptions::window(now));
    retain_live_windows(&mut app.windows, true, |_| Ok(false));
    app.adopt(vec![cached_window(10, "Rediscovered")]);
    assert!(app.windows[0].subscriptions.is_none());
}

#[test]
fn closed_marker_requires_confirmed_absence_not_discovery_or_access_failure() {
    let mut windows = cache(vec![cached_window(10, "Closed")]);
    let key = windows[0].key;
    let candidates = HashSet::from([10, 11]);
    let closed: HashSet<_> = retain_live_windows(&mut windows, false, |_| Ok(false))
        .into_iter()
        .collect();
    assert!(!confirmed_windowless(
        &windows,
        true,
        key.pid,
        Some(&candidates),
        &closed
    ));
    assert!(confirmed_windowless(
        &windows,
        true,
        key.pid,
        Some(&HashSet::from([10])),
        &closed
    ));
    assert!(!confirmed_windowless(
        &windows, false, key.pid, None, &closed
    ));
    assert!(confirmed_windowless(&windows, true, key.pid, None, &closed));

    let mut minimized = cached_window(12, "Minimized");
    minimized.minimized = true;
    let mut windows = cache(vec![minimized]);
    assert!(retain_live_windows(&mut windows, false, |_| Ok(true)).is_empty());
    assert!(!confirmed_windowless(
        &windows, true, key.pid, None, &closed
    ));
}

#[test]
fn partial_space_refresh_preserves_other_windows_and_updates_existing_ones() {
    let mut cached = cache(vec![cached_window(10, "A"), cached_window(11, "B")]);
    merge_windows(&mut cached, vec![cached_window(11, "Renamed")]);
    assert_eq!(cached.len(), 2);
    assert_eq!(cached[0].title, "A");
    assert_eq!(cached[1].title, "Renamed");
    merge_windows(&mut cached, Vec::new());
    assert!(retain_live_windows(&mut cached, false, |_| Ok(true)).is_empty());
    assert_eq!(cached.len(), 2);
    merge_windows(&mut cached, vec![cached_window(12, "C")]);
    assert!(retain_live_windows(&mut cached, false, |_| Ok(true)).is_empty());
    assert_eq!(
        cached
            .iter()
            .map(|window| window.key.id)
            .collect::<Vec<_>>(),
        [10, 11, 12]
    );
}

#[test]
fn absent_surface_does_not_remove_a_live_minimized_window_or_its_metadata() {
    let mut cached = cache(vec![
        cached_window(10, "A"),
        cached_window(11, "B"),
        cached_window(12, "C"),
    ]);
    retain_live_windows(&mut cached, false, |window| {
        window.minimized = window.key.id == 11;
        Ok(window.key.id != 12)
    });
    assert_eq!(
        cached
            .iter()
            .map(|window| window.key.id)
            .collect::<Vec<_>>(),
        [10, 11]
    );
    assert!(cached[1].minimized);
    assert_eq!(cached[1].title, "B");
}

#[test]
fn closed_ax_window_is_removed_even_when_windowserver_retains_its_surface() {
    let mut cached = cache(vec![cached_window(10, "Closed"), cached_window(11, "Open")]);
    retain_live_windows(&mut cached, false, |window| Ok(window.key.id != 10));
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].key.id, 11);
}

#[test]
fn unresponsive_window_is_not_mistaken_for_a_closed_window() {
    let mut cached = cache(vec![cached_window(10, "Busy")]);
    retain_live_windows(&mut cached, false, |_| {
        bail!("Accessibility request timed out")
    });
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].key.id, 10);
}

#[test]
fn workspace_recovery_retires_stale_handles_without_excluding_their_surfaces() {
    let mut tracker = Tracker::default();
    let mut cached = cache(vec![
        cached_window(10, "Other Space"),
        cached_window(11, "Current"),
    ]);
    let previous = cached[0].key;
    tracker.closed_windows.insert(previous);
    tracker.resume();
    tracker.closed_windows.extend(retain_live_windows(
        &mut cached,
        tracker.recovering,
        |window| Ok(window.key.id == 11),
    ));
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].key.id, 11);
    assert!(!tracker.closed_windows.contains(&previous));
    assert!(!confirmed_windowless(
        &[],
        true,
        previous.pid,
        Some(&HashSet::from([10])),
        &tracker.closed_windows
    ));
    assert!(confirmed_windowless(
        &[],
        true,
        previous.pid,
        None,
        &tracker.closed_windows
    ));
}

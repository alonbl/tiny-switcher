use super::*;

#[test]
fn one_operation_slices_share_time_between_sweep_fresh_retry_and_discovery() {
    let mut tracker = Tracker::default();
    let now = Instant::now();
    let fresh = WindowKey { pid: 1, id: 1 };
    let retry = WindowKey { id: 2, ..fresh };
    let remote = WindowKey { id: 3, ..fresh };
    tracker
        .metadata_retries
        .insert(retry, (now, Change::Document));
    tracker.adoptions.insert(
        remote,
        Adoption {
            element_id: 17,
            due: now,
            attempts_left: 3,
        },
    );
    for id in 4..12 {
        tracker
            .reconciliation
            .push_back((WindowKey { id, ..fresh }, Check::Live));
    }
    for id in 4..12 {
        observers::queue_changed(fresh, Change::State);
        assert!(
            matches!(tracker.next_work(now), Some(Work::Sweep(key, Check::Live)) if key.id == id)
        );
        assert!(
            matches!(tracker.next_work(now), Some(Work::Metadata(key, Change::State, ReadLane::Notification)) if key == fresh)
        );
        observers::queue_changed(fresh, Change::State);
        assert!(
            matches!(tracker.next_work(now), Some(Work::Metadata(key, Change::Document, ReadLane::Retry)) if key == retry)
        );
        assert!(matches!(tracker.next_work(now), Some(Work::Adopt(key)) if key == remote));
    }
    observers::reset_changes();
}

#[test]
fn suspended_reads_rotate_with_sweeps_and_applications_and_retire_with_their_pid() {
    let mut tracker = Tracker::default();
    tracker.fixture_initializing();
    let now = Instant::now();
    let pid = std::process::id() as i32;
    let key = WindowKey { pid, id: 1 };
    for (lane, source) in [
        (
            ReadLane::Notification,
            Source::Metadata(key, Change::Document),
        ),
        (
            ReadLane::Retry,
            Source::Metadata(WindowKey { id: 2, ..key }, Change::State),
        ),
        (
            ReadLane::Discovery,
            Source::Discovery(WindowKey { id: 3, ..key }),
        ),
    ] {
        tracker.reads[lane as usize] =
            Some((source, WindowRead::Fullscreen(cached_window(1, "Paused"))));
    }
    for _ in 0..2 {
        tracker.reconciliation.push_back((key, Check::Live));
        assert!(matches!(tracker.next_work(now), Some(Work::Sweep(..))));
        assert!(matches!(
            tracker.next_work(now),
            Some(Work::Resume(ReadLane::Notification))
        ));
        assert!(matches!(
            tracker.next_work(now),
            Some(Work::Resume(ReadLane::Retry))
        ));
        assert!(matches!(
            tracker.next_work(now),
            Some(Work::Resume(ReadLane::Discovery))
        ));
        assert!(matches!(tracker.next_work(now), Some(Work::Application(_))));
        tracker.requeue_app(pid);
    }
    tracker.remove_app(pid);
    assert!(tracker.next_work(now).is_none());
}

#[test]
fn reconciliation_reports_sweep_completion_once_without_browser_changes() {
    let mut tracker = Tracker::default();
    tracker.synchronize_apps(Vec::new());
    tracker
        .reconciliation
        .push_back((WindowKey { pid: 1, id: 2 }, Check::Live));
    let result = tracker.reconcile();
    assert!(result.sweep_completed);
    assert!(!result.browser_metadata_changed);
    assert!(!tracker.reconcile().sweep_completed);
}

#[test]
fn targeted_checks_do_not_report_a_periodic_sweep() {
    let mut tracker = Tracker::default();
    let key = WindowKey { pid: 1, id: 2 };
    tracker.reconciliation.push_back((key, Check::SubscribeNew));
    assert!(!tracker.is_reconciling());
    assert!(!tracker.reconcile().sweep_completed);
    tracker.reconciliation.push_back((key, Check::Live));
    assert!(!tracker.reconcile().sweep_completed);
}

#[test]
fn subscriptions_between_periodic_passes_do_not_steal_sweep_completion() {
    let mut tracker = Tracker::default();
    let key = WindowKey { pid: 7, id: 10 };
    for id in 1..=3 {
        tracker.synchronize_apps(Vec::new());
        tracker.reconciliation.push_back((key, Check::Live));
        tracker.reconciliation.push_back((key, Check::SubscribeNew));
        assert!(tracker.reconcile().sweep_completed);
        tracker
            .reconciliation
            .push_back((WindowKey { id, ..key }, Check::SubscribeNew));
        assert!(!tracker.reconcile().sweep_completed);
    }
}

#[test]
fn individual_refreshes_do_not_restart_the_periodic_sweep_clock() {
    let mut tracker = Tracker::default();
    let app = tracked_app();
    let pid = app.info.pid;
    tracker.apps.insert(pid, app);
    tracker.queue_refresh(pid);
    assert!(!tracker.is_reconciling());
    tracker.queue_app(pid, EnumerationReason::Periodic);
    tracker.queue_refresh(pid);
    assert!(tracker.is_reconciling());
    tracker.remove_app(pid);
    assert!(!tracker.is_reconciling());
}

#[test]
fn queued_refresh_coalesces_and_yields_between_apps_and_resume_drops_partial_reads() {
    let mut tracker = Tracker::default();
    for pid in [1, 2] {
        let mut app = tracked_app();
        app.info.pid = pid;
        app.app = Some(Element::application(std::process::id() as i32).unwrap());
        tracker.apps.insert(pid, app);
        tracker.queue_app(pid, EnumerationReason::Periodic);
        tracker.queue_refresh(pid);
        tracker.queue_refresh(pid);
    }
    let now = Instant::now();
    for expected in [1, 2] {
        let Some(Work::Application(pid)) = tracker.next_work(now) else {
            panic!("missing application")
        };
        assert_eq!(pid, expected);
        tracker.step_app(pid, now);
        let task = tracker.apps[&pid].task.as_ref().unwrap();
        assert!(matches!(task.stage, AppStage::Observer));
        assert_eq!(task.reason, EnumerationReason::Notification);
    }
    assert_eq!(tracker.applications.len(), 2);
    tracker
        .apps
        .get_mut(&1)
        .unwrap()
        .task
        .as_mut()
        .unwrap()
        .reading = Some(WindowRead::Fullscreen(cached_window(10, "Stale")));
    let key = WindowKey { pid: 1, id: 2 };
    tracker.reads[ReadLane::Discovery as usize] = Some((
        Source::Discovery(key),
        WindowRead::Fullscreen(cached_window(2, "Stale")),
    ));
    tracker.resume();
    assert!(!tracker.is_reconciling());
    assert!(tracker.reads.iter().all(Option::is_none));
    assert!(tracker.apps.values().all(|app| app.task.is_none()));
}

#[test]
fn discovered_tokens_retry_without_rescanning_and_retire_on_failure_or_resume() {
    let mut tracker = Tracker::default();
    let app = tracked_app();
    let pid = app.info.pid;
    tracker.apps.insert(pid, app);
    let key = WindowKey { pid, id: 10 };
    tracker.inventory.live.insert(key);
    tracker
        .inventory
        .candidates
        .insert(pid, HashSet::from([10]));
    let remote = || discovery::RemoteWindow {
        pid,
        id: 10,
        element_id: 42,
    };
    tracker.discovered(remote()).unwrap();
    let now = Instant::now();
    tracker.adopt_discovered(key, now, Err(anyhow::anyhow!("timeout")));
    tracker.discovered(remote()).unwrap();
    assert!(tracker.discovery_targets().is_empty());
    assert_eq!(tracker.next_adoption(now + Duration::from_secs(1)), None);
    let retry = now + Duration::from_secs(2);
    assert_eq!(tracker.next_adoption(retry), Some(key));
    tracker.adopt_discovered(key, retry, Ok(cached_window(10, "Recovered")));
    assert_eq!(tracker.apps[&pid].windows[0].remote_id, Some(42));
    tracker.apps.get_mut(&pid).unwrap().windows.remove(key);
    tracker.discovered(remote()).unwrap();
    for i in 1..=3 {
        let due = retry + Duration::from_secs(i * 2);
        assert_eq!(tracker.next_adoption(due), Some(key));
        tracker.adopt_discovered(key, due, Err(anyhow::anyhow!("timeout")));
    }
    assert!(tracker.adoptions.is_empty());
    assert!(!tracker.app_windows_closed(pid));
    let exhausted = retry + Duration::from_secs(6);
    assert!(tracker.discovery_targets_at(exhausted).is_empty());
    let due = exhausted + Duration::from_secs(2);
    let targets = tracker.discovery_targets_at(due);
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].rescan, Some(key.id));
    tracker.rescans.insert(key, Some(now));
    tracker.discovered(remote()).unwrap();
    for i in 0..3 {
        tracker.adopt_discovered(
            key,
            due + Duration::from_secs(i * 2),
            Err(anyhow::anyhow!("timeout")),
        );
    }
    assert!(
        tracker
            .discovery_targets_at(due + Duration::from_secs(60))
            .is_empty()
    );
    tracker.discovered(remote()).unwrap();
    assert!(tracker.adoptions.is_empty());
    tracker.resume();
    assert!(tracker.adoptions.is_empty());
    assert_eq!(tracker.discovery_targets()[0].rescan, None);
}

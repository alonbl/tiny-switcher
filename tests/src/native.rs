use super::super::*;
use super::super::{
    document_tracking::next_document,
    scheduler::{ReadLane, Work},
    window_cache::{RefreshOutcome, replace_window, retain_live_window},
};
use super::{AppStage, EnumerationReason};
use crate::model::{CurrentEntry, CycleDirection};
use crate::model::{Entry, History, Mode, Session};
use crate::native::{
    Browser, OwnedCf, PageNode, Permission, Permissions, find_page_url, focused_window_id,
    make_key_window, next_revision,
};
use crate::{
    discovery,
    native::{DocumentTarget, WindowElements},
};
use accessibility_sys::*;
use anyhow::bail;
use std::time::Duration;

fn merge_windows(cached: &mut WindowCache, updates: Vec<Window>) {
    for update in updates {
        cached.adopt_window(update);
    }
}

impl TrackedApp {
    fn adopt(&mut self, windows: Vec<Window>) {
        merge_windows(&mut self.windows, windows);
    }
}

impl Tracker {
    pub(crate) fn fixture_windowless(&mut self, pid: i32, candidate: Option<u32>) {
        let mut app = tracked_app();
        app.info.pid = pid;
        app.windows_readable = true;
        self.apps.insert(pid, app);
        self.fixture_inventory(pid, candidate);
    }

    pub(crate) fn fixture_inventory(&mut self, pid: i32, candidate: Option<u32>) {
        let mut inventory = Inventory::default();
        if let Some(id) = candidate {
            inventory.candidates.insert(pid, HashSet::from([id]));
        }
        self.replace_inventory(inventory);
    }

    pub(crate) fn fixture_close_source(&mut self, key: WindowKey) {
        let mut app = tracked_app();
        app.info.pid = key.pid;
        let mut window = cached_window(key.id, "Closing");
        window.key = key;
        app.adopt(vec![window]);
        self.apps.insert(key.pid, app);
    }

    pub(crate) fn fixture_finish_enumeration(&mut self, pid: i32, complete: bool) {
        assert_eq!(self.applications.pop_front(), Some(pid));
        let task = self.apps.get_mut(&pid).unwrap().task.as_mut().unwrap();
        task.stage = AppStage::Enumerate;
        task.cursor = WindowElements::Done(complete);
        self.step_app(pid, Instant::now());
    }

    pub(crate) fn fixture_priority(&self) -> Option<i32> {
        self.startup_priority
    }

    pub(crate) fn fixture_initializing(&mut self) {
        let app = tracked_app();
        let pid = app.info.pid;
        self.apps.insert(pid, app);
        self.queue_app(pid, EnumerationReason::Periodic);
    }

    pub(crate) fn fixture_close_window(&mut self, key: WindowKey) {
        self.refresh_changed_window(key, Change::State, Instant::now(), Ok(None));
    }

    pub(crate) fn fixture_windows(&mut self) {
        let mut app = tracked_app();
        self.cancel_app_tasks(&HashSet::from([app.info.pid]));
        app.initializing = false;
        app.adopt(vec![cached_window(10, "A"), cached_window(20, "B")]);
        self.apps.insert(app.info.pid, app);
    }
}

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
fn finder_desktop_without_a_window_id_still_switches_to_the_previous_app() {
    let mut history = History::default();
    history.observe(2, Some(20));
    history.observe(1, Some(10));
    let desktop = focused_window_id(
        1,
        Err(anyhow::anyhow!(
            "resolve WindowServer ID: Accessibility error {kAXErrorFailure}"
        )),
    );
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
    history.observe(1, reopened);
    assert_eq!(history.current_window(1), Some(11));
}

fn tracked_app() -> TrackedApp {
    TrackedApp::new(AppInfo {
        pid: std::process::id() as i32,
        name: "Fixture".into(),
        hidden: false,
        browser: None,
    })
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

fn cache(windows: Vec<Window>) -> WindowCache {
    let mut cached = WindowCache::default();
    merge_windows(&mut cached, windows);
    cached
}

fn retain_live_windows(
    cached: &mut WindowCache,
    recovering: bool,
    mut check: impl FnMut(&mut Window) -> Result<bool>,
) -> Vec<WindowKey> {
    let keys: Vec<_> = cached.iter().map(|w| w.key).collect();
    keys.into_iter()
        .filter(|&key| {
            retain_live_window(cached, key, recovering, &mut check) == RefreshOutcome::Closed
        })
        .collect()
}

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

fn retry_document<'a>(
    windows: impl Iterator<Item = &'a mut Window>,
    now: Instant,
    read: impl FnOnce(&Window) -> Result<Option<String>>,
) {
    if let (Some(window), _) = next_document(windows, now) {
        let result = read(window);
        window.update_document(result, now);
    }
}

#[test]
fn refreshed_or_reused_browser_windows_reject_stale_url_results() {
    let now = Instant::now();
    let mut windows = cache(vec![cached_window(1, "A")]);
    windows.items[0].remote_id = Some(17);
    let target = DocumentTarget {
        key: windows[0].key,
        browser: Browser::Firefox,
        revision: windows[0].document_revision,
        remote_id: Some(17),
    };
    for title in ["A", "B", "A"] {
        merge_windows(&mut windows, vec![cached_window(1, title)]);
        assert!(!windows.items[0].finish_document(target, Ok(Some("stale".into())), now));
        assert_eq!(windows[0].remote_id, Some(17));
        assert!(windows[0].document_url.is_none());
    }
    let current = DocumentTarget {
        revision: windows[0].document_revision,
        ..target
    };
    assert!(windows.items[0].finish_document(current, Ok(Some("current".into())), now));
    let mut reopened = cached_window(1, "A");
    assert!(!reopened.finish_document(current, Ok(Some("stale".into())), now));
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
fn history_excludes_closed_surfaces_still_in_inventory() {
    let mut tracker = Tracker::default();
    let key = WindowKey { pid: 1, id: 2 };
    tracker.inventory.live.insert(key);
    assert!(tracker.live_windows().contains(&key));
    tracker.closed_windows.insert(key);
    assert!(!tracker.live_windows().contains(&key));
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
fn repeated_enumeration_and_focus_preserve_an_inflight_url_read() {
    let now = Instant::now();
    let mut tracker = Tracker::default();
    let mut app = tracked_app();
    let pid = app.info.pid;
    app.info.browser = Some(Browser::Firefox);
    let mut window = cached_window(10, "Same page");
    window.document_retry_at = Some(now);
    app.adopt(vec![window.clone()]);
    tracker.apps.insert(pid, app);
    let target = tracker.next_browser_document(now, None).0.unwrap();
    window.document_revision = crate::model::DocumentRevision(next_revision());
    tracker
        .apps
        .get_mut(&pid)
        .unwrap()
        .adopt(vec![window.clone()]);
    assert!(!tracker.refresh_changed_window(window.key, Change::Revalidate, now, Ok(Some(window))));
    assert!(tracker.finish_browser_document(target, Ok(Some("https://example.test/".into())), now));
    assert!(tracker.next_browser_document(now, None).0.is_none());
}

#[test]
fn minimize_preserves_pending_document_but_same_title_notification_revalidates() {
    let now = Instant::now();
    let mut window = cached_window(1, "A");
    window.update_document(Ok(Some("https://example.test/".into())), now);
    let revision = window.document_revision;
    let page = window.page_id;
    let mut update = cached_window(1, "A");
    update.minimized = true;
    update.document_retry_at = Some(now);
    assert!(!replace_window(&mut window, update.clone(), Change::State).document);
    assert!(window.minimized);
    assert_eq!(window.document_revision, revision);
    assert_eq!(window.page_id, page);
    assert!(!window.document_url_pending());
    assert!(replace_window(&mut window, update, Change::Document).document);
    assert_ne!(window.document_revision, revision);
    assert!(window.document_url_pending());
    assert_eq!(window.page_id, page);
}

fn cached_window(id: u32, title: &str) -> Window {
    let pid = std::process::id() as i32;
    Window {
        key: WindowKey { pid, id },
        title: title.into(),
        title_available: true,
        minimized: false,
        fullscreen: None,
        document_url: None,
        page_id: None,
        document_revision: crate::model::DocumentRevision(next_revision()),
        remote_id: None,
        document_retry_at: None,
        // This test exercises cache reconciliation, not AX operations on the element.
        element: Element::application(pid).unwrap(),
        subscriptions: None,
    }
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
fn page_identity_follows_live_windows_not_filtered_overlay_requests() {
    let now = Instant::now();
    let mut windows = cache(vec![cached_window(10, "A"), cached_window(20, "B")]);
    let url = || Ok(Some("https://example.test/page".into()));
    for window in &mut windows.items {
        window.update_document(url(), now);
    }
    let first = windows[0].page_id.unwrap();
    windows.items[1].update_document(url(), now);
    let mut refreshed = cached_window(10, "A");
    refreshed.document_retry_at = Some(now);
    merge_windows(&mut windows, vec![refreshed]);
    windows.items[0].update_document(Ok(None), now);
    windows.items[0].update_document(url(), now);
    assert_eq!(windows[0].page_id, Some(first));
    windows.items[0].update_document(Ok(Some("https://example.test/other".into())), now);
    assert_ne!(windows[0].page_id, Some(first));
    retain_live_windows(&mut windows, false, |window| Ok(window.key.id != 10));
    let mut reopened = cached_window(10, "A");
    reopened.update_document(url(), now);
    assert_ne!(reopened.page_id, Some(first));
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
fn changed_safari_page_precedes_revalidation_of_other_cached_pages() {
    let now = Instant::now();
    let mut windows = cache(
        (1..=19)
            .map(|id| {
                let mut window = cached_window(id, "Cached page");
                window.document_url = Some("https://example.test/cached".into());
                window.document_retry_at = Some(now);
                window
            })
            .collect(),
    );
    let mut changed = cached_window(19, "New tab");
    changed.document_retry_at = Some(now + Duration::from_millis(1));
    merge_windows(&mut windows, vec![changed]);
    retry_document(
        windows.items.iter_mut(),
        now + Duration::from_millis(1),
        |window| {
            assert_eq!(window.key.id, 19);
            Ok(Some("https://example.test/new-tab".into()))
        },
    );
    assert_eq!(
        windows[18].document_url.as_deref(),
        Some("https://example.test/new-tab")
    );

    let mut restored = cached_window(19, "Cached page");
    restored.document_retry_at = Some(now + Duration::from_millis(2));
    merge_windows(&mut windows, vec![restored]);
    retry_document(
        windows.items.iter_mut(),
        now + Duration::from_millis(2),
        |window| {
            assert_eq!(window.key.id, 19);
            Ok(Some("https://example.test/cached".into()))
        },
    );
    assert!(
        windows.iter().all(|window| {
            window.document_url.as_deref() == Some("https://example.test/cached")
        })
    );
}

#[test]
fn missing_url_retries_cannot_starve_an_overdue_cached_page() {
    let now = Instant::now();
    let mut windows = [cached_window(10, "Loading"), cached_window(11, "Cached")];
    windows[1].document_url = Some("https://example.test/cached".into());
    for window in &mut windows {
        window.document_retry_at = Some(now);
    }
    retry_document(windows.iter_mut(), now, |window| {
        assert_eq!(window.key.id, 10);
        Ok(None)
    });
    let retry = windows[0].document_retry_at.unwrap();
    retry_document(windows.iter_mut(), retry, |window| {
        assert_eq!(window.key.id, 11);
        Ok(Some("https://example.test/updated".into()))
    });
    retry_document(windows.iter_mut(), retry, |window| {
        assert_eq!(window.key.id, 10);
        Ok(None)
    });
}

#[test]
fn missing_safari_urls_retry_one_at_a_time_and_stop_after_recovery() {
    let now = Instant::now();
    let mut windows = [cached_window(10, "Loading"), cached_window(11, "Timed out")];
    windows[0].update_document(Ok(None), now);
    windows[1].update_document(Err(anyhow::anyhow!("Fixture AX timeout")), now);
    retry_document(windows.iter_mut(), now + Duration::from_secs(1), |_| {
        panic!("Retry ran before its deadline")
    });
    let due = now + Duration::from_secs(2);
    retry_document(windows.iter_mut(), due, |window| {
        assert_eq!(window.key.id, 10);
        Ok(None)
    });
    retry_document(windows.iter_mut(), due, |window| {
        assert_eq!(window.key.id, 11);
        Ok(Some("https://example.test/recovered".into()))
    });
    assert!(windows[0].document_url.is_none());
    assert_eq!(
        windows[1].document_url.as_deref(),
        Some("https://example.test/recovered")
    );
    assert!(windows[1].document_retry_at.is_none());
    retry_document(windows.iter_mut(), due, |_| {
        panic!("Successful or postponed reads must not retry immediately")
    });
    retry_document(windows.iter_mut(), due + Duration::from_secs(2), |window| {
        assert_eq!(window.key.id, 10);
        Ok(Some("https://example.test/loaded".into()))
    });
    assert!(
        windows
            .iter()
            .all(|window| window.document_retry_at.is_none())
    );
}

#[test]
fn background_browser_url_reads_retain_known_pages_but_not_changed_tabs() {
    let now = Instant::now();
    let mut windows = vec![cached_window(10, "Same page")];
    windows[0].update_document(Ok(Some("https://example.test/old".into())), now);
    windows[0].update_document(Ok(None), now);
    assert_eq!(
        windows[0].document_url.as_deref(),
        Some("https://example.test/old")
    );
    assert!(windows[0].document_url_pending());
    retry_document(windows.iter_mut(), now + Duration::from_secs(1), |_| {
        panic!("Unavailable background page retried too soon")
    });
    retry_document(windows.iter_mut(), now + Duration::from_secs(2), |_| {
        Err(anyhow::anyhow!("Fixture unavailable background tree"))
    });
    assert_eq!(
        windows[0].document_url.as_deref(),
        Some("https://example.test/old")
    );
    assert!(windows[0].document_url_pending());
    retry_document(windows.iter_mut(), now + Duration::from_secs(4), |_| {
        Ok(Some("https://example.test/new".into()))
    });
    assert_eq!(
        windows[0].document_url.as_deref(),
        Some("https://example.test/new")
    );
    assert!(!windows[0].document_url_pending());

    let mut changed = cached_window(10, "Different tab");
    let mut windows = cache(windows);
    changed.document_retry_at = Some(now + Duration::from_secs(5));
    merge_windows(&mut windows, vec![changed]);
    retry_document(
        windows.items.iter_mut(),
        now + Duration::from_secs(5),
        |_| Ok(None),
    );
    assert!(windows[0].document_url.is_none());
    assert!(windows[0].document_url_pending());
}

#[test]
fn window_refresh_preserves_cached_urls_until_lazy_refresh_and_clears_changed_titles() {
    let now = Instant::now();
    let mut cached = cache(vec![cached_window(10, "Same page")]);
    cached.items[0].update_document(Ok(Some("https://example.test/old".into())), now);
    let mut update = cached_window(10, "Same page");
    update.document_retry_at = Some(now);
    merge_windows(&mut cached, vec![update]);
    assert_eq!(
        cached[0].document_url.as_deref(),
        Some("https://example.test/old")
    );
    assert_eq!(cached[0].document_retry_at, Some(now));

    retry_document(cached.items.iter_mut(), now, |_| {
        Err(anyhow::anyhow!("Fixture timeout"))
    });
    let deadline = cached[0].document_retry_at;
    let mut update = cached_window(10, "Same page");
    update.document_retry_at = Some(now + Duration::from_millis(100));
    merge_windows(&mut cached, vec![update]);
    assert_eq!(cached[0].document_retry_at, deadline);

    cached.items[0].update_document(Ok(Some("https://example.test/old".into())), now);
    let mut update = cached_window(10, "New page");
    update.document_retry_at = Some(now);
    merge_windows(&mut cached, vec![update]);
    assert!(cached[0].document_url.is_none());
    retry_document(cached.items.iter_mut(), now, |_| {
        Ok(Some("https://example.test/new".into()))
    });
    assert_eq!(
        cached[0].document_url.as_deref(),
        Some("https://example.test/new")
    );
}

#[test]
fn safari_url_comes_from_the_page_view_not_the_window_or_page_contents() {
    let mut visited = Vec::new();
    let url = find_page_url(0, |node, _| {
        visited.push(node);
        Ok(match node {
            0 => PageNode::Children(vec![1, 2]),
            1 => PageNode::Children(Vec::new()),
            2 => PageNode::Children(vec![3]),
            3 => PageNode::Page(Some("https://example.test/active".into())),
            _ => panic!("Search entered page contents"),
        })
    })
    .unwrap();
    assert_eq!(url.as_deref(), Some("https://example.test/active"));
    assert_eq!(visited, [0, 1, 2, 3]);
    assert_eq!(
        find_page_url(0, |_, _| Ok(PageNode::<i32>::Page(None))).unwrap(),
        None
    );
}

#[test]
fn safari_page_search_rejects_ambiguous_and_unbounded_trees() {
    assert!(
        find_page_url(0, |node, _| Ok(match node {
            0 => PageNode::Children(vec![1, 2]),
            _ => PageNode::Page(Some("https://example.test/".into())),
        }))
        .unwrap_err()
        .to_string()
        .contains("multiple page views")
    );
    assert!(
        find_page_url(0, |_, _| Ok(PageNode::Children(vec![0; 128])))
            .unwrap_err()
            .to_string()
            .contains("node limit")
    );
    assert!(
        find_page_url(0, |node, _| Ok(PageNode::Children(vec![node + 1])))
            .unwrap_err()
            .to_string()
            .contains("depth limit")
    );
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

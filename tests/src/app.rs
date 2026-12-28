use super::*;
use crate::model::{CurrentEntry, CycleDirection};

use crate::input::Input;
use crate::model::{Direction, Entry, Mode, Session};
use std::process::Command;

fn entry(id: u32) -> Entry {
    Entry {
        pid: 42,
        window_id: Some(id),
        title: format!("Fixture {id}"),
        app_name: "Fixture".into(),
        minimized: false,
        closed: false,
        fullscreen: None,
    }
}

pub(super) fn fixture() -> (tempfile::TempDir, std::sync::mpsc::Receiver<Event>, App) {
    make_fixture(false)
}

fn make_fixture(overlay: bool) -> (tempfile::TempDir, std::sync::mpsc::Receiver<Event>, App) {
    let directory =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let mut command = if overlay {
        let mut command = Command::new(std::env::var_os("TINY_SWITCHER_TEST_OVERLAY").unwrap());
        command.arg("--overlay-fixture");
        command
    } else {
        let mut command = Command::new(std::env::var_os("TINY_SWITCHER_TEST_UI_FIXTURE").unwrap());
        command.arg("fragmented").arg(directory.path());
        command
    };
    let (sender, events) = sync_channel(128);
    let ui = ui::Ui::spawn(
        &mut command,
        sender.clone(),
        Duration::from_secs(10),
        Duration::from_secs(2),
    )
    .unwrap();
    let mut app = App {
        tracker: native::Tracker::default(),
        activation_read: None,
        history: History::default(),
        switching: switching::Switching::new(),
        ui,
        discovery: discovery::Discovery::start(sender.clone()),
        scan: DiscoveryState::Ready {
            restart: false,
            retry_at: None,
        },
        awaiting_workspace_activation: false,
        pending_close: None,
        browser_icons: BrowserIcons::start(sender).unwrap(),
    };
    if overlay {
        app.tracker.fixture_windows();
        let pid = std::process::id() as i32;
        app.history.observe(pid, Some(10));
        // Use observed focus rather than querying the user's foreground application.
        app.history.transition.begin(
            crate::model::WindowKey { pid, id: 10 },
            SessionGeneration::INITIAL,
            Instant::now(),
        );
    } else {
        app.switching.session = Session::new(
            Mode::AllWindows,
            vec![entry(10), entry(20)],
            CycleDirection::Forward,
            CurrentEntry::Present,
        );
    }
    (directory, events, app)
}

fn expect_layout(app: &mut App, events: &std::sync::mpsc::Receiver<Event>) {
    let Event::Layout {
        generation,
        columns,
    } = events.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("Swift did not prepare the new session")
    };
    assert!(app.ui.accepts(generation));
    app.layout(generation, columns, Instant::now()).unwrap();
}

fn expect_selection(app: &App, events: &std::sync::mpsc::Receiver<Event>, id: u32) {
    let Event::Mouse(action) = events.recv_timeout(Duration::from_secs(5)).unwrap() else {
        panic!("Missing rendered selection")
    };
    assert!(app.ui.accepts(action.generation));
    assert_eq!(action.window_id, Some(id));
}

#[test]
fn stale_activation_does_not_interrupt_the_current_startup_gesture() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.tracker.fixture_initializing();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    let mut batch = EventBatch::default();
    app.activated(&mut batch, pid + 1, false, Some(pid))
        .unwrap();
    assert!(app.switching.active());
    assert!(batch.refresh.is_empty());
    app.activated(&mut batch, pid + 1, false, Some(pid + 1))
        .unwrap();
    assert!(!app.switching.active());
}

#[test]
fn interrupted_startup_retires_newer_presses_before_a_trailing_repeat() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.tracker.fixture_initializing();
    let first = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    let second = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    for input in [first, second, first] {
        app.apply_input(input).unwrap();
    }
    assert_eq!(app.switching.pending_actions.len(), 3);
    app.interrupt_startup(None).unwrap();
    assert!(second.is_cancelled());
    assert!(app.switching.pending_actions.is_empty());
    assert!(!app.switching.active());
}

#[test]
fn known_activation_only_refreshes_the_affected_application() {
    let (_directory, _events, mut app) = fixture();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let mut batch = EventBatch::default();
    app.activated(&mut batch, pid, true, Some(pid)).unwrap();
    assert!(!batch.synchronized);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
    app.observe_focus(&mut batch, pid, Some(99));
    assert!(app.activation_read.is_none());
    assert_eq!(app.history.current_window(pid), Some(99));
    assert_eq!(batch.refresh, HashSet::from([pid]));
}

#[test]
fn rejected_refresh_retires_the_session_before_another_selection() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let generation = app.ui.generation();
    let pid = std::process::id() as i32;
    app.tracker.apps.get_mut(&pid).unwrap().info.name = "x".repeat(1024 * 1024);
    app.switching.overlay_revision = u64::MAX;
    app.refresh_overlay(Instant::now()).unwrap();
    assert!(app.switching.session.is_none());
    assert!(!app.ui.accepts(generation));
    app.action(Action::Navigate(Direction::Right)).unwrap();
    app.action(Action::Commit).unwrap();
}

#[test]
fn unchanged_inventory_skips_refresh_until_a_tracked_app_exits() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    let deadline = app.switching.overlay_refresh;
    app.refresh_overlay(deadline).unwrap();
    assert_eq!(app.switching.overlay_refresh, deadline);
    app.tracker.remove_app(std::process::id() as i32);
    app.refresh_overlay(deadline).unwrap();
    assert!(app.switching.session.as_ref().unwrap().entries.is_empty());
    app.action(Action::Cancel).unwrap();
}

#[test]
fn return_but_not_release_confirms_a_highlighted_app_after_the_last_window_closes() {
    for (action, deferred) in [
        (Action::Commit, false),
        (Action::Confirm, false),
        (Action::Commit, true),
        (Action::Confirm, true),
    ] {
        let (_directory, _events, mut app) = fixture();
        let session = app.switching.session.as_mut().unwrap();
        // An impossible PID makes reopen observable without launching an application.
        session.refresh(vec![Entry {
            pid: i32::MAX,
            window_id: None,
            closed: true,
            ..entry(20)
        }]);
        assert!(session.commit_target().is_none());
        app.ui.begin_session(session, Instant::now()).unwrap();
        let result = if deferred {
            let generation = app.ui.generation();
            app.action(Action::Navigate(Direction::Down)).unwrap();
            app.action(action).unwrap();
            // A later Command release must not overwrite a pending Return.
            app.action(Action::Commit).unwrap();
            app.layout(generation, NonZeroUsize::MIN, Instant::now())
        } else {
            app.action(action)
        };
        if action == Action::Confirm {
            assert_eq!(
                result.unwrap_err().to_string(),
                format!("Application {} has exited", i32::MAX)
            );
        } else {
            result.unwrap();
        }
        assert!(app.switching.session.is_none());
    }
}

#[test]
fn commit_reconciles_a_departed_app_before_the_overlay_refresh_deadline() {
    for action in [Action::Commit, Action::Confirm] {
        let (_directory, _events, mut app) = fixture();
        app.tracker.fixture_windows();
        let entries = app.entries(Mode::AllWindows, None);
        app.switching.session = Session::new(
            Mode::AllWindows,
            entries,
            CycleDirection::Forward,
            CurrentEntry::Present,
        );
        app.switching.overlay_revision = app.tracker.revision();
        app.ui
            .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
            .unwrap();
        let generation = app.ui.generation();
        let now = Instant::now();
        app.switching.overlay_refresh = now + OVERLAY_REFRESH;
        app.tracker.remove_app(std::process::id() as i32);
        app.refresh_overlay(now).unwrap();
        let session = app.switching.session.as_ref().unwrap();
        assert!(session.commit_target().is_some());
        app.action(action).unwrap();
        assert!(app.switching.session.is_none());
        assert!(!app.ui.accepts(generation));
    }
}

struct Controls;
impl hotkeys::GestureControl for Controls {
    fn cancel(&mut self) {
        panic!("unexpected cancellation")
    }
    fn finish_input(&mut self, _: Input) {}
}

#[test]
fn confirmed_closure_requires_fresh_focus_before_the_next_shortcut() {
    let (_directory, _events, mut app) = make_fixture(true);
    let key = app.history.transition.target().unwrap();
    app.history.transition.cancel();
    app.tracker.fixture_close_window(key);
    let now = Instant::now();
    let mut maintenance = Maintenance {
        reconciliation: now,
        last_permissions: None,
    };
    app.finish_batch(EventBatch::default(), &mut Controls, &mut maintenance, now)
        .unwrap();
    assert_eq!(app.history.current_focus(), Some((key.pid, None)));
    assert_eq!(app.history.window_rank(key.pid, key.id), 0);
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, key.pid);
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AppWindows,
        CycleDirection::Forward,
        input,
        Some(key.pid),
    )
    .unwrap();
    assert_eq!(app.activation_read.as_ref().unwrap().pid, key.pid);
    assert!(!app.tracker.enumerating(key.pid));
}

#[test]
fn departing_switch_target_recovers_foreground_once_without_reviving_the_pid() {
    for stale_front in [false, true] {
        let (_directory, _events, mut app) = make_fixture(true);
        let pid = app.history.transition.target().unwrap().pid;
        let other = pid + 1;
        assert!(!app.history.observe(other, Some(30)));
        app.activation_read = Some(native::ActivationRead::new(pid));
        app.forget_app(pid, || Ok(Some(if stale_front { pid } else { other })))
            .unwrap();
        let expected = (!stale_front).then_some(other);
        assert_eq!(app.history.transition.target(), None);
        assert_eq!(app.history.current_focus(), expected.map(|id| (id, None)));
        assert_eq!(app.activation_read.as_ref().map(|read| read.pid), expected);
        assert_eq!(app.history.window_rank(pid, 10), 0);
        app.forget_app(pid, || panic!("duplicate departure"))
            .unwrap();
    }
}

#[test]
fn closing_a_pending_target_rechecks_the_actual_foreground_before_the_deadline() {
    let (_directory, _events, mut app) = make_fixture(true);
    let mut target = app.history.transition.target().unwrap();
    target.id = 20;
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, Instant::now());
    let front = target.pid + 1;
    assert!(!app.history.observe(front, Some(30)));
    app.tracker.fixture_close_window(target);
    let closed = app.tracker.reconcile().newly_closed;
    assert_eq!(closed, [target]);
    app.reconcile_closed_windows(closed, || Ok(Some(front)))
        .unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_focus(), Some((front, None)));
    assert_eq!(app.activation_read.as_ref().unwrap().pid, front);
    assert!(app.history.observe_activation(front, Some(40)));
    assert_eq!(app.history.current_window(front), Some(40));
    assert_eq!(app.history.window_rank(front, 30), 0);
    let closed = app.tracker.reconcile().newly_closed;
    assert!(closed.is_empty());
    app.reconcile_closed_windows(closed, || panic!("already reconciled"))
        .unwrap();
}

#[test]
fn shortcut_before_initial_inventory_reaches_swift_after_the_first_batch() {
    for mode in [Mode::AppWindows, Mode::AllWindows] {
        let (_directory, events, mut app) = make_fixture(true);
        app.tracker.fixture_initializing();
        let now = Instant::now();
        let mut maintenance = Maintenance {
            reconciliation: now,
            last_permissions: None,
        };
        let mut batch = EventBatch::default();
        let mut input = Input::new(Action::Cycle(mode, CycleDirection::Forward)).unwrap();
        input.pressed_at = now - Duration::from_millis(350);
        assert!(
            app.handle_event(
                Event::Input(input),
                &mut batch,
                &mut Controls,
                &mut maintenance
            )
            .unwrap()
        );
        app.drain_actions().unwrap();
        assert!(app.switching.active());
        assert!(app.switching.session.is_none());
        app.tracker.fixture_windows();
        app.finish_batch(batch, &mut Controls, &mut maintenance, now)
            .unwrap();
        expect_layout(&mut app, &events);
        app.maintain(&mut maintenance, now, || true, || false)
            .unwrap();
        expect_selection(&app, &events, 20);
        app.action(Action::Cancel).unwrap();
    }
}

#[test]
fn shortcut_waits_for_missing_focus_and_replays_after_an_ax_observation() {
    let (_directory, events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.history = History::default();
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(Mode::AppWindows, CycleDirection::Forward, input, Some(pid))
        .unwrap();
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.session.is_none());
    app.observe_focus(&mut EventBatch::default(), pid, Some(10));
    // Pin the fixture frontmost without consulting the desktop.
    app.history.transition.begin(
        crate::model::WindowKey { pid, id: 10 },
        SessionGeneration::INITIAL,
        Instant::now(),
    );
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.pending_actions.is_empty());
    expect_layout(&mut app, &events);
    assert_eq!(app.switching.session.as_ref().unwrap().selected, 1);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn uncached_foreground_window_waits_for_enumeration_before_replaying_release() {
    for focus_first in [true, false] {
        let (_directory, events, mut app) = make_fixture(true);
        let pid = std::process::id() as i32;
        app.tracker.apps.get_mut(&pid).unwrap().windows = Default::default();
        if focus_first {
            app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
                .unwrap();
        } else {
            app.history = History::default();
            let input =
                Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
            app.cycle_for_frontmost(Mode::AppWindows, CycleDirection::Forward, input, Some(pid))
                .unwrap();
            let mut batch = EventBatch::default();
            app.observe_focus(&mut batch, pid, Some(10));
            for target in batch.refresh {
                app.tracker.queue_refresh(target);
            }
            app.history.transition.begin(
                crate::model::WindowKey { pid, id: 10 },
                SessionGeneration::INITIAL,
                Instant::now(),
            );
        }
        app.action(Action::Navigate(Direction::Down)).unwrap();
        app.action(Action::Commit).unwrap();
        app.resume_startup(Instant::now()).unwrap();
        assert!(app.tracker.enumerating(pid));
        assert!(app.switching.session.is_none());
        assert!(events.try_recv().is_err());
        app.tracker.fixture_windows();
        app.resume_startup(Instant::now()).unwrap();
        let session = app.switching.session.as_ref().unwrap();
        assert!(session.is_committing());
        assert_eq!(session.entries[session.selected].window_id, Some(20));
        app.action(Action::Cancel).unwrap();
    }
}

#[test]
fn cancelling_a_switch_releases_priority_without_dropping_the_refresh() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = std::process::id() as i32;
    app.tracker.apps.get_mut(&pid).unwrap().windows = Default::default();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.prioritize_pending_switch();
    assert_eq!(app.tracker.fixture_priority(), Some(pid));
    app.action(Action::Cancel).unwrap();
    assert_eq!(app.tracker.fixture_priority(), None);
    assert!(app.tracker.enumerating(pid));
}

#[test]
fn release_during_initial_inventory_can_be_cancelled_before_replay() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.tracker.fixture_initializing();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Commit).unwrap();
    assert_eq!(app.switching.pending_actions.len(), 2);
    app.action(Action::Cancel).unwrap();
    app.tracker.fixture_windows();
    app.resume_startup(Instant::now()).unwrap();
    assert!(!app.switching.active());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn first_shortcut_prepares_and_reveals_the_previous_window_in_swift() {
    for mode in [Mode::AllWindows, Mode::AppWindows] {
        let (_directory, events, mut app) = make_fixture(true);
        app.action(Action::Cycle(mode, CycleDirection::Forward))
            .unwrap();
        expect_layout(&mut app, &events);
        app.ui
            .reveal(
                app.switching.session.as_ref().unwrap(),
                Instant::now() + Duration::from_secs(1),
                true,
            )
            .unwrap();
        expect_selection(&app, &events, 20);
        app.action(Action::Cancel).unwrap();
    }
}

#[test]
fn arrow_updates_the_prepared_swift_selection_without_rebuilding() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    expect_layout(&mut app, &events);
    app.action(Action::Navigate(Direction::Right)).unwrap();
    expect_selection(&app, &events, 10);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn mode_change_waits_for_focus_without_restarting_the_reveal_delay() {
    for (first, next) in [
        (Mode::AllWindows, Mode::AppWindows),
        (Mode::AppWindows, Mode::AllWindows),
    ] {
        let (_directory, events, mut app) = make_fixture(true);
        let pid = std::process::id() as i32;
        let mut initial = Input::new(Action::Cycle(first, CycleDirection::Forward)).unwrap();
        initial.pressed_at -= Duration::from_millis(250);
        app.apply_input(initial).unwrap();
        expect_layout(&mut app, &events);
        let retired = app.ui.generation();
        app.history = History::default();
        let input = Input::new(Action::Cycle(next, CycleDirection::Forward)).unwrap();
        app.cycle_for_frontmost(next, CycleDirection::Forward, input, Some(pid))
            .unwrap();
        assert!(!app.ui.accepts(retired));
        assert!(app.switching.session.is_none());
        assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
        app.observe_focus(&mut EventBatch::default(), pid, Some(20));
        app.history.transition.begin(
            crate::model::WindowKey { pid, id: 20 },
            SessionGeneration::INITIAL,
            Instant::now(),
        );
        app.resume_startup(Instant::now()).unwrap();
        expect_layout(&mut app, &events);
        let session = app.switching.session.as_ref().unwrap();
        assert_eq!(session.mode, next);
        app.ui.reveal(session, input.pressed_at, true).unwrap();
        expect_selection(&app, &events, 10);
        app.action(Action::Cancel).unwrap();
    }
}

#[test]
fn swift_receives_replacement_snapshots_before_and_after_reveal() {
    let (_directory, events, mut app) = make_fixture(true);
    for mode in [Mode::AllWindows, Mode::AppWindows, Mode::AllWindows] {
        app.action(Action::Cycle(mode, CycleDirection::Forward))
            .unwrap();
        expect_layout(&mut app, &events);
        if mode == Mode::AppWindows {
            app.ui
                .reveal(
                    app.switching.session.as_ref().unwrap(),
                    Instant::now() + Duration::from_secs(1),
                    true,
                )
                .unwrap();
            expect_selection(&app, &events, 20);
        }
    }
    expect_selection(&app, &events, 20);
    app.action(Action::Cancel).unwrap();
}

#[test]
fn release_before_first_layout_ignores_the_retired_reply() {
    let (_directory, events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.tracker.apps.clear();
    assert!(app.action(Action::Commit).is_err());
    let Event::Layout {
        generation,
        columns,
    } = events.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("missing layout")
    };
    app.layout(generation, columns, Instant::now()).unwrap();
    assert!(app.switching.session.is_none());
    assert!(!app.ui.accepts(generation));
}

#[test]
fn rapid_cycle_and_release_retire_a_blocked_document_read() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.browser_icons
        .tick(
            &mut app.tracker,
            &mut app.ui,
            app.switching.session.as_ref(),
            Instant::now(),
        )
        .unwrap();
    let (events, results) = sync_channel(1);
    app.browser_icons.block_document_read(generation, events);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let error = app.action(Action::Commit).unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(!app.ui.accepts(generation));
    app.browser_icons
        .tick(
            &mut app.tracker,
            &mut app.ui,
            app.switching.session.as_ref(),
            Instant::now(),
        )
        .unwrap();
    assert!(matches!(
        results.recv_timeout(Duration::from_secs(2)),
        Ok(Event::BrowserDocument(_))
    ));
}

#[test]
fn sleep_retires_inflight_discovery_even_if_results_arrive_after_unlock() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    app.scan = DiscoveryState::Running;
    app.suspend_workspace().unwrap();
    assert!(app.switching.session.is_none());
    app.awaiting_workspace_activation = false;
    app.discover().unwrap();
    let refresh = app.switching.overlay_refresh;
    app.discovered(vec![discovery::RemoteWindow {
        pid: 42,
        id: 10,
        element_id: 1,
    }]);
    assert_eq!(app.switching.overlay_refresh, refresh);
    let now = Instant::now();
    app.discovery_finished(false, now);
    assert!(matches!(
        app.scan,
        DiscoveryState::Ready {
            restart: true,
            retry_at: Some(due)
        } if due == now + DISCOVERY_PAUSE
    ));
}

#[test]
fn interaction_rechecks_guarded_focus_before_selecting_the_previous_window() {
    let (_directory, _events, mut app) = make_fixture(true);
    let pid = app.history.transition.target().unwrap().pid;
    let mut batch = EventBatch::default();
    app.observe_focus(&mut batch, pid, Some(20));
    assert_eq!(app.history.current_window(pid), Some(10));

    app.user_interaction(|| Ok(Some(pid))).unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_window(pid), None);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, pid);
    app.user_interaction(|| panic!("no transition to interrupt"))
        .unwrap();
    assert!(app.history.observe_activation(pid, Some(20)));
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(Mode::AppWindows, CycleDirection::Forward, input, Some(pid))
        .unwrap();
    let session = app.switching.session.as_ref().unwrap();
    assert_eq!(session.entries[session.selected].window_id, Some(10));
}

#[test]
fn verification_timeout_requires_fresh_focus_before_cycling_in_the_same_app() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let now = Instant::now();
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, now);
    assert!(!app.history.observe(target.pid, Some(20)));
    app.check_focus_transition(
        now + Duration::from_secs(3),
        || Ok(Some(target.pid)),
        |_| Err(anyhow::anyhow!("AX timeout")),
    )
    .unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_focus(), Some((target.pid, None)));
    assert_eq!(app.activation_read.as_ref().unwrap().pid, target.pid);
    let input = Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap();
    app.cycle_for_frontmost(
        Mode::AppWindows,
        CycleDirection::Forward,
        input,
        Some(target.pid),
    )
    .unwrap();
    assert!(app.switching.session.is_none());
    assert!(app.switching.active());
    app.observe_focus(&mut EventBatch::default(), target.pid, Some(20));
    assert_eq!(app.history.current_window(target.pid), Some(20));
    assert!(app.activation_read.is_none());
}

#[test]
fn verification_without_a_focused_window_retires_the_older_activation_read() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let now = Instant::now();
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, now);
    app.activation_read = Some(native::ActivationRead::new(target.pid));
    app.check_focus_transition(now, || panic!("not due"), |_| panic!("not due"))
        .unwrap();
    assert!(app.activation_read.is_some());
    app.check_focus_transition(
        now + Duration::from_secs(3),
        || Ok(Some(target.pid)),
        |_| Ok(None),
    )
    .unwrap();
    assert_eq!(app.history.current_focus(), Some((target.pid, None)));
    assert!(app.activation_read.is_none());
}

#[test]
fn focus_verification_discards_a_window_from_an_app_that_lost_foreground() {
    let (_directory, _events, mut app) = make_fixture(true);
    let target = app.history.transition.target().unwrap();
    let now = Instant::now();
    let next = target.pid + 1;
    app.history = History::default();
    app.history
        .transition
        .begin(target, SessionGeneration::INITIAL, now);
    let front = std::cell::Cell::new(target.pid);
    app.check_focus_transition(
        now + Duration::from_secs(3),
        || Ok(Some(front.get())),
        |pid| {
            assert_eq!(pid, target.pid);
            front.set(next);
            Ok(Some(target.id))
        },
    )
    .unwrap();
    assert_eq!(app.history.transition.target(), None);
    assert_eq!(app.history.current_focus(), Some((next, None)));
    assert_eq!(app.history.window_rank(target.pid, target.id), 0);
    assert_eq!(app.activation_read.as_ref().unwrap().pid, next);
}

#[test]
fn unreadable_front_window_preserves_app_focus_until_ax_recovers() {
    let (_directory, _events, mut app) = fixture();
    app.history.observe(17, Some(9));
    app.observe_frontmost(42, Err(anyhow::anyhow!("AX timeout")));
    assert_eq!(app.history.current_focus(), Some((42, None)));
    app.observe_frontmost(42, Ok(Some(10)));
    assert_eq!(app.history.current_window(42), Some(10));
}

#[test]
fn late_activation_failure_keeps_new_layout_and_navigation_active() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let previous = app.ui.generation();
    app.action(Action::Cancel).unwrap();
    app.switching.session = Session::new(
        Mode::AllWindows,
        vec![entry(10), entry(20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let current = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.report_activation_error(previous, "Previous switch failed")
        .unwrap();
    assert!(app.ui.accepts(current));
    app.layout(current, NonZeroUsize::new(1).unwrap(), Instant::now())
        .unwrap();
    assert_eq!(app.switching.session.as_ref().unwrap().selected, 1);
}

#[test]
fn favicon_image_retries_coalesce_and_reject_hidden_or_retired_sessions() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    let now = Instant::now();
    let due = Some(now + Duration::from_millis(500));
    assert_eq!(
        app.browser_icons
            .retry(&app.ui, generation, PageId::new(1).unwrap(), now),
        due
    );
    assert_eq!(
        app.browser_icons.retry(
            &app.ui,
            generation,
            PageId::new(1).unwrap(),
            now + Duration::from_millis(100)
        ),
        due
    );
    assert!(
        app.browser_icons
            .retry(
                &app.ui,
                generation.next().unwrap(),
                PageId::new(1).unwrap(),
                now
            )
            .is_none()
    );
    app.ui.hide().unwrap();
    assert!(
        app.browser_icons
            .retry(&app.ui, generation, PageId::new(1).unwrap(), now)
            .is_none()
    );
}

#[test]
fn command_release_after_tile_close_retires_the_overlay_and_dispatches_the_surviving_selection() {
    for remaining in [vec![10, 20], vec![10], vec![]] {
        let (_directory, _events, mut app) = fixture();
        app.ui
            .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
            .unwrap();
        let generation = app.ui.generation();
        // No real windows are touched: native requests reach an empty tracker.
        let close = app
            .mouse_action(ui::MouseAction {
                command: ui::MouseCommand::Close,
                generation,
                pid: 42,
                window_id: Some(20),
                sequence: input::next_sequence().unwrap(),
            })
            .unwrap_err();
        assert!(close.to_string().contains("Selected window 20 has closed"));
        assert!(app.ui.accepts(generation));
        let expected = remaining.last().copied();
        app.switching
            .session
            .as_mut()
            .unwrap()
            .refresh(remaining.into_iter().map(entry).collect());
        let result = app.action(Action::Commit);
        if let Some(id) = expected {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains(&format!("Selected window {id} has closed"))
            );
        } else {
            result.unwrap();
        }
        assert!(app.switching.session.is_none());
        assert!(!app.ui.accepts(generation));
        app.action(Action::Commit).unwrap();
    }
}

#[test]
fn early_arrows_and_cycles_commit_in_order_only_after_the_current_layout_arrives() {
    let (_directory, _events, mut app) = fixture();
    app.switching.session = Session::new(
        Mode::AllWindows,
        (1..=8).map(entry).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Up)).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Commit).unwrap();
    assert!(app.ui.accepts(generation));
    app.layout(
        generation.next().unwrap(),
        NonZeroUsize::new(3).unwrap(),
        Instant::now(),
    )
    .unwrap();
    assert_eq!(app.switching.session.as_ref().unwrap().selected, 0);
    let error = app
        .layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap_err();
    // The empty tracker proves which target was dispatched without focusing real windows.
    assert!(error.to_string().contains("Selected window 8 has closed"));
    assert!(app.switching.session.is_none());
    assert!(!app.ui.accepts(generation));
    app.layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap();
    app.action(Action::Commit).unwrap();
}

#[test]
fn linear_cycling_commits_without_a_layout_response() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let error = app.action(Action::Commit).unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(app.switching.session.is_none());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn cancellation_retires_arrows_waiting_for_layout() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Navigate(Direction::Right)).unwrap();
    app.action(Action::Cancel).unwrap();
    app.drain_actions().unwrap();
    app.layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap();
    assert!(app.switching.session.is_none());
    assert!(app.switching.pending_actions.is_empty());
    assert!(!app.ui.accepts(generation));
}

#[test]
fn mode_change_cannot_replace_an_expired_layout_before_maintenance() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let generation = app.ui.generation();
    app.apply_input_at(
        Input::new(Action::Cycle(Mode::AppWindows, CycleDirection::Forward)).unwrap(),
        Instant::now() + Duration::from_secs(3),
    )
    .unwrap();
    assert!(!app.switching.active());
    assert_eq!(app.ui.generation(), generation);
    assert!(!app.ui.accepts(generation));
}

#[test]
fn expired_layout_rejects_release_and_confirmation_without_queued_navigation() {
    for action in [Action::Commit, Action::Confirm] {
        let (_directory, _events, mut app) = fixture();
        app.ui
            .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
            .unwrap();
        let generation = app.ui.generation();
        app.apply_input_at(
            Input::new(action).unwrap(),
            Instant::now() + Duration::from_secs(3),
        )
        .unwrap();
        assert!(!app.switching.active());
        assert!(!app.ui.accepts(generation));
        assert!(app.history.transition.target().is_none());
    }
}

#[test]
fn expired_layout_cannot_dispatch_a_deferred_commit_before_maintenance() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.layout(
        generation,
        NonZeroUsize::MIN,
        Instant::now() + Duration::from_secs(3),
    )
    .unwrap();
    assert!(!app.switching.active());
    assert!(!app.ui.accepts(generation));
}

struct GestureSequence {
    app: App,
    now: Instant,
}

impl GestureSequence {
    fn press(&mut self, action: Action) {
        let mut input = Input::new(action).unwrap();
        input.pressed_at = self.now;
        self.app.apply_input(input).unwrap();
    }

    fn complete_inventory_after(&mut self, elapsed: Duration) {
        self.now += elapsed;
        self.app.tracker.fixture_windows();
        self.app.resume_startup(self.now).unwrap();
    }
}

#[test]
fn cmd_w_monitor_never_follows_a_queued_switch_to_another_app() {
    let (_directory, _events, mut app) = make_fixture(true);
    app.tracker.fixture_initializing();
    app.action(Action::Cycle(Mode::AppWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::CloseRequested).unwrap();
    assert_eq!(app.switching.pending_actions.len(), 3);
    assert!(app.pending_close.is_none());
    app.tracker.fixture_windows();
    app.resume_startup(Instant::now()).unwrap();
    assert!(app.switching.session.as_ref().unwrap().is_committing());
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::CloseRequested).unwrap();
    assert_eq!(app.switching.pending_actions.len(), 1);
    assert_eq!(
        app.switching.pending_actions[0].action,
        Action::Cycle(Mode::AllWindows, CycleDirection::Forward)
    );
    assert!(app.pending_close.is_none());
    app.action(Action::Cancel).unwrap();
}

#[test]
fn startup_replays_queued_navigation_only_before_the_deadline() {
    for (delay_ms, replay) in [(1999, true), (2000, false), (2001, false)] {
        let (_directory, _events, app) = make_fixture(true);
        let mut sequence = GestureSequence {
            app,
            now: Instant::now(),
        };
        sequence.app.tracker.fixture_initializing();
        sequence.press(Action::Cycle(Mode::AppWindows, CycleDirection::Forward));
        sequence.press(Action::Navigate(Direction::Down));
        sequence.press(Action::Commit);
        sequence.complete_inventory_after(Duration::from_millis(delay_ms));
        assert!(sequence.app.switching.pending_actions.is_empty());
        assert_eq!(sequence.app.switching.active(), replay);
        if replay {
            assert!(
                sequence
                    .app
                    .switching
                    .session
                    .as_ref()
                    .unwrap()
                    .is_committing()
            );
            sequence.press(Action::Cancel);
        }
    }
}

#[test]
fn missing_layout_cancels_waiting_and_queued_gestures_and_retires_late_replies() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let now = Instant::now() + Duration::from_secs(3);
    assert!(app.check_gesture_timeout(now).unwrap());
    assert!(!app.check_gesture_timeout(now).unwrap());
    assert!(app.switching.session.is_none());
    assert!(app.switching.pending_actions.is_empty());
    assert!(!app.ui.accepts(generation));
    app.layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap();
    app.drain_actions().unwrap();
    app.action(Action::Commit).unwrap();
    assert!(app.switching.session.is_none());
}

#[test]
fn later_gesture_survives_a_deferred_commit_even_when_the_old_target_closed() {
    let (_directory, _events, mut app) = fixture();
    app.switching.session = Session::new(
        Mode::AllWindows,
        (1..=8).map(entry).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Up)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Navigate(Direction::Right)).unwrap();
    app.drain_actions().unwrap();
    assert_eq!(
        app.switching
            .pending_actions
            .iter()
            .map(|input| input.action)
            .collect::<Vec<_>>(),
        [
            Action::Cycle(Mode::AllWindows, CycleDirection::Forward),
            Action::Navigate(Direction::Right)
        ]
    );
    let error = app
        .layout(generation, NonZeroUsize::new(3).unwrap(), Instant::now())
        .unwrap_err();
    assert!(error.to_string().contains("Selected window 7 has closed"));
    assert!(app.switching.session.is_none());
    assert_eq!(app.switching.pending_actions.len(), 2);

    // Seed candidates for the next gesture without querying the real desktop.
    app.switching.session = Session::new(
        Mode::AllWindows,
        (1..=8).map(entry).collect(),
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.switching
        .session
        .as_mut()
        .unwrap()
        .set_columns(NonZeroUsize::new(3).unwrap());
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    app.drain_actions().unwrap();
    assert_eq!(app.switching.session.as_ref().unwrap().selected, 2);
    assert!(app.switching.pending_actions.is_empty());
    let error = app.action(Action::Commit).unwrap_err();
    assert!(error.to_string().contains("Selected window 3 has closed"));
    assert!(app.switching.session.is_none());
}

#[test]
fn deferred_gesture_queue_overflow_cancels_instead_of_replaying_partial_input() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    for _ in 0..128 {
        app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
            .unwrap();
    }
    app.handle_input(Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap())
        .unwrap();
    assert!(app.switching.session.is_none());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn later_release_is_replayed_after_the_earlier_layout_commit() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    app.action(Action::Commit).unwrap();
    assert_eq!(
        app.switching
            .pending_actions
            .iter()
            .map(|input| input.action)
            .collect::<Vec<_>>(),
        [
            Action::Cycle(Mode::AllWindows, CycleDirection::Forward),
            Action::Commit
        ]
    );
    app.layout(generation, NonZeroUsize::new(1).unwrap(), Instant::now())
        .unwrap_err();
    app.switching.session = Session::new(
        Mode::AllWindows,
        vec![entry(10), entry(20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    app.drain_actions().unwrap();
    assert!(app.switching.session.is_none());
    assert!(app.switching.pending_actions.is_empty());
}

#[test]
fn unresolved_window_server_candidate_blocks_a_stale_quit() {
    let (_directory, _events, mut app) = fixture();
    let pid = i32::MAX;
    app.tracker.fixture_windowless(pid, None);
    let entries = app.entries(Mode::AllWindows, None);
    assert!(entries[0].closed);
    app.switching.session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.switching.overlay_revision = app.tracker.revision();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    app.tracker.fixture_windowless(pid, Some(42));
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Close,
        generation: app.ui.generation(),
        pid,
        window_id: None,
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    let session = app.switching.session.as_mut().unwrap();
    assert!(!session.entries[0].closed);
    assert!(!session.awaiting_close(Instant::now()));
}

#[test]
fn stale_app_close_is_ignored_after_windows_are_discovered() {
    let (_directory, _events, mut app) = fixture();
    let pid = std::process::id() as i32;
    app.tracker.fixture_initializing();
    let entries = app.entries(Mode::AllWindows, None);
    assert_eq!(entries[0].window_id, None);
    app.switching.session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.tracker.fixture_windows();
    app.switching.overlay_revision = u64::MAX;
    app.switching.overlay_refresh = Instant::now() + OVERLAY_REFRESH;
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Close,
        generation,
        pid,
        window_id: None,
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    assert!(app.ui.accepts(generation));
    let session = app.switching.session.as_mut().unwrap();
    assert!(!session.awaiting_close(Instant::now()));
    assert_eq!(session.entries.len(), 2);
    assert!(
        session
            .entries
            .iter()
            .all(|entry| entry.window_id.is_some())
    );
}

#[test]
fn stale_click_does_not_commit_a_surviving_window_or_discard_input() {
    let (_directory, _events, mut app) = fixture();
    app.tracker.fixture_windows();
    let pid = std::process::id() as i32;
    let mut entries = app.entries(Mode::AllWindows, None);
    entries.push(Entry { pid, ..entry(99) });
    app.switching.session = Session::new(
        Mode::AllWindows,
        entries,
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.switching.overlay_revision = u64::MAX;
    app.switching.overlay_refresh = Instant::now() + OVERLAY_REFRESH;
    app.switching
        .pending_actions
        .push_back(Input::new(Action::Navigate(Direction::Down)).unwrap());
    app.mouse_action(ui::MouseAction {
        command: ui::MouseCommand::Select,
        generation,
        pid,
        window_id: Some(99),
        sequence: input::next_sequence().unwrap(),
    })
    .unwrap();
    assert!(app.ui.accepts(generation));
    assert_eq!(app.switching.pending_actions.len(), 1);
    let session = app.switching.session.as_ref().unwrap();
    assert_eq!(session.entries.len(), 2);
    assert_eq!(session.selected, 0);
}

#[test]
fn mouse_selection_retires_only_older_input_and_commits_the_clicked_target() {
    let (_directory, _events, mut app) = fixture();
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, CycleDirection::Forward))
        .unwrap();
    let click = input::next_sequence().unwrap();
    let newer = Input::new(Action::Cycle(Mode::AllWindows, CycleDirection::Forward)).unwrap();
    app.apply_input(newer).unwrap();
    for (generation, id) in [(generation.next().unwrap(), 10), (generation, 99)] {
        app.mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation,
            pid: 42,
            window_id: Some(id),
            sequence: click,
        })
        .unwrap();
        assert_eq!(app.switching.pending_actions.len(), 2);
        assert!(app.switching.session.is_some());
    }
    let error = app
        .mouse_action(ui::MouseAction {
            command: ui::MouseCommand::Select,
            generation,
            pid: 42,
            window_id: Some(10),
            sequence: click,
        })
        .unwrap_err();
    assert!(error.to_string().contains("Selected window 10 has closed"));
    assert!(app.switching.session.is_none());
    assert!(!app.ui.accepts(generation));
    assert_eq!(app.switching.pending_actions.len(), 1);
    assert_eq!(
        app.switching.pending_actions.front().unwrap().sequence,
        newer.sequence
    );

    // Replay without querying or focusing the real desktop.
    app.switching.session = Session::new(
        Mode::AllWindows,
        vec![entry(10), entry(20)],
        CycleDirection::Forward,
        CurrentEntry::Absent,
    );
    app.ui
        .begin_session(app.switching.session.as_ref().unwrap(), Instant::now())
        .unwrap();
    app.drain_actions().unwrap();
    assert_eq!(app.switching.session.as_ref().unwrap().selected, 1);
    assert!(app.switching.pending_actions.is_empty());
}

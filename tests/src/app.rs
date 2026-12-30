use super::*;
use crate::model::{CurrentEntry, CycleDirection};

use crate::input::Input;
use crate::model::{Direction, Entry, Mode, Session};
use std::process::Command;

#[test]
fn queue_overflow_reports_the_first_failure_even_when_shutdown_is_requested() {
    let reason = OnceLock::new();
    let stop = std::sync::atomic::AtomicBool::new(true);
    assert!(shutdown_result(&reason, Ok(())).is_ok());
    stop.store(false, Ordering::Relaxed);
    let (sender, _receiver) = sync_channel(1);
    sender.try_send(Event::UserInteraction).unwrap();
    let full = sender.try_send(Event::UserInteraction).unwrap_err();
    record_failure(&reason, &stop, anyhow::anyhow!("input: {full}"));
    assert!(stop.load(Ordering::Acquire));
    record_failure(&reason, &stop, anyhow::anyhow!("later error"));
    assert!(
        shutdown_result(&reason, Ok(()))
            .unwrap_err()
            .to_string()
            .starts_with("input:")
    );
}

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

pub(super) fn make_fixture(
    overlay: bool,
) -> (tempfile::TempDir, std::sync::mpsc::Receiver<Event>, App) {
    let directory = crate::process_fixture::test_directory();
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
        app.switching.set_session(Session::new(
            Mode::AllWindows,
            vec![entry(10), entry(20)],
            CycleDirection::Forward,
            CurrentEntry::Present,
        ));
    }
    (directory, events, app)
}

fn expect_layout(app: &mut App, events: &std::sync::mpsc::Receiver<Event>) {
    let Event::Layout {
        generation,
        columns,
        frame,
        presented_ns,
        ..
    } = events.recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("Swift did not prepare the new session")
    };
    assert!(app.ui.accepts(generation));
    if let Some(presented_ns) = presented_ns {
        app.switching.set_panel_frame(frame, presented_ns);
    }
    app.layout(generation, columns, Instant::now()).unwrap();
}

fn expect_selection(app: &App, events: &std::sync::mpsc::Receiver<Event>, id: u32) {
    let mut event = events.recv_timeout(Duration::from_secs(5)).unwrap();
    if let Event::Layout {
        generation,
        presented_ns: Some(_),
        ..
    } = event
    {
        assert!(app.ui.accepts(generation));
        event = events.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    let Event::Mouse(action) = event else {
        panic!("Missing rendered selection")
    };
    assert!(app.ui.accepts(action.generation));
    assert_eq!(action.window_id, Some(id));
}

struct Controls;
impl hotkeys::GestureControl for Controls {
    fn cancel(&mut self) {
        panic!("unexpected cancellation")
    }
    fn finish_input(&mut self, _: Input) {}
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

#[path = "app/focus.rs"]
mod focus;

#[path = "app/gestures.rs"]
mod gestures;

#[path = "app/mouse.rs"]
mod mouse;

#[path = "app/overlay.rs"]
mod overlay;

#[path = "app/startup.rs"]
mod startup;

use super::*;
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

fn fixture() -> (tempfile::TempDir, std::sync::mpsc::Receiver<Event>, App) {
    let directory =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let executable = std::env::var_os("TINY_SWITCHER_TEST_UI_FIXTURE").unwrap();
    let (sender, events) = sync_channel(128);
    let ui = ui::Ui::spawn(
        Command::new(executable)
            .arg("fragmented")
            .arg(directory.path()),
        sender.clone(),
        Duration::from_secs(3),
        Duration::from_secs(2),
    )
    .unwrap();
    let app = App {
        tracker: native::Tracker::default(),
        history: History::default(),
        session: Session::new(Mode::AllWindows, vec![entry(10), entry(20)], false, true),
        ui,
        discovery: discovery::Discovery::start(sender.clone()),
        discovery_pending: false,
        discovery_restart: false,
        discovery_retry_at: None,
        awaiting_workspace_activation: false,
        focus_deadline: None,
        pending_close: None,
        overlay_refresh: Instant::now(),
        favicons: favicons::Worker::start(sender).unwrap(),
        favicon_request: None,
        favicon_access_pending: false,
        favicon_retry_at: Instant::now(),
        favicon_reload_at: None,
    };
    (directory, events, app)
}

#[test]
fn command_release_after_tile_close_retires_the_overlay_and_dispatches_the_surviving_selection() {
    for remaining in [vec![10, 20], vec![10], vec![]] {
        let (_directory, _events, mut app) = fixture();
        app.ui.show(app.session.as_ref().unwrap()).unwrap();
        let generation = app.ui.generation();
        // No real windows are touched: native requests reach an empty tracker.
        let close = app
            .mouse_action(ui::MouseAction {
                command: ui::MouseCommand::Close,
                generation,
                pid: 42,
                window_id: Some(20),
            })
            .unwrap_err();
        assert!(close.to_string().contains("Selected window 20 has closed"));
        assert!(app.ui.accepts(generation));
        let expected = remaining.last().copied();
        app.session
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
        assert!(app.session.is_none());
        assert!(!app.ui.accepts(generation));
        app.action(Action::Commit).unwrap();
    }
}

#[test]
fn early_arrows_and_cycles_commit_in_order_only_after_the_current_layout_arrives() {
    let (_directory, _events, mut app) = fixture();
    app.session = Session::new(Mode::AllWindows, (1..=8).map(entry).collect(), false, false);
    app.ui.show(app.session.as_ref().unwrap()).unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Up)).unwrap();
    app.action(Action::Cycle(Mode::AllWindows, false)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Commit).unwrap();
    assert!(app.ui.accepts(generation));
    app.layout(generation + 1, NonZeroUsize::new(3).unwrap())
        .unwrap();
    assert_eq!(app.session.as_ref().unwrap().selected, 0);
    let error = app
        .layout(generation, NonZeroUsize::new(3).unwrap())
        .unwrap_err();
    // The empty tracker proves which target was dispatched without focusing real windows.
    assert!(error.to_string().contains("Selected window 8 has closed"));
    assert!(app.session.is_none());
    assert!(!app.ui.accepts(generation));
    app.layout(generation, NonZeroUsize::new(3).unwrap())
        .unwrap();
    app.action(Action::Commit).unwrap();
}

#[test]
fn cancellation_retires_arrows_waiting_for_layout() {
    let (_directory, _events, mut app) = fixture();
    app.ui.show(app.session.as_ref().unwrap()).unwrap();
    let generation = app.ui.generation();
    app.action(Action::Navigate(Direction::Down)).unwrap();
    app.action(Action::Commit).unwrap();
    app.action(Action::Cancel).unwrap();
    app.layout(generation, NonZeroUsize::new(3).unwrap())
        .unwrap();
    assert!(app.session.is_none());
    assert!(!app.ui.accepts(generation));
}

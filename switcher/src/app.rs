use crate::model::{PageId, SessionGeneration};
mod close_handoff;
mod focus;
mod switching;

use close_handoff::PendingClose;

use std::collections::{HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

use crate::browser_icons::BrowserIcons;
use crate::input::{Action, Input};
use crate::model::{History, Session};
use crate::{discovery, favicons, hotkeys, input, native, ui};
use anyhow::{Context, Result};

const VERSION: &str = env!(
    "TINY_SWITCHER_VERSION",
    "Build through CMake to set the product version"
);
const BUILD: &str = env!(
    "TINY_SWITCHER_BUILD",
    "Build through CMake to set the build number"
);

use tiny_switcher_common::{STOP, install_signal_handlers, state_lock};
static EVENTS: OnceLock<SyncSender<Event>> = OnceLock::new();
const EVENT_BATCH: usize = 256;
const EVENT_CAPACITY: usize = 1024;
const DISCOVERY_PAUSE: Duration = Duration::from_millis(50);
const PERMISSION_POLL: Duration = Duration::from_millis(100);
const TAP_RETRY: Duration = Duration::from_secs(2);
const EVENT_POLL: Duration = Duration::from_millis(20);
const OVERLAY_REFRESH: Duration = Duration::from_millis(500);
const RECONCILE_INTERVAL: Duration = Duration::from_secs(2);

fn running_batch(events: impl Iterator<Item = Event>) -> Option<Vec<Event>> {
    events
        .take(EVENT_BATCH)
        .map(|event| {
            if matches!(event, Event::UiClosed) {
                None
            } else {
                Some(event)
            }
        })
        .collect()
}

pub(crate) enum Event {
    Input(input::Input),
    Mouse(ui::MouseAction),
    Layout {
        generation: SessionGeneration,
        columns: NonZeroUsize,
    },
    Focus(i32, Option<u32>),
    Activated {
        pid: i32,
        window_id: Option<u32>,
        regular: bool,
    },
    WorkspaceSuspended,
    WorkspaceResumed,
    UserInteraction,
    Refresh(i32),
    ApplicationsChanged,
    Terminated(i32),
    RequestPermission(native::Permission),
    Discovered(Vec<discovery::RemoteWindow>),
    DiscoveryFinished {
        more: bool,
    },
    ReopenFinished(SessionGeneration, Option<String>),
    Favicons(favicons::Loaded),
    BrowserDocument(crate::browser_icons::Document),
    FaviconBatchDrained(SessionGeneration),
    RequestFaviconAccess,
    RetryFavicons(SessionGeneration, PageId),
    UiClosed,
}

pub(crate) fn emit(event: Event) {
    if let Some(sender) = EVENTS.get()
        && sender.try_send(event).is_err()
    {
        eprintln!("tiny-switcher: native event queue full or closed; stopping");
        STOP.store(true, Ordering::Relaxed);
    }
}

enum DiscoveryState {
    Ready {
        restart: bool,
        retry_at: Option<Instant>,
    },
    Running,
    Retiring,
}

impl DiscoveryState {
    fn restart(&mut self) {
        *self = match self {
            Self::Ready { .. } => Self::Ready {
                restart: true,
                retry_at: None,
            },
            Self::Running | Self::Retiring => Self::Retiring,
        }
    }
}

struct App {
    tracker: native::Tracker,
    history: History,
    session: Option<Session>,
    pending_actions: VecDeque<Input>,
    ui: ui::Ui,
    discovery: discovery::Discovery,
    scan: DiscoveryState,
    awaiting_workspace_activation: bool,
    pending_close: Option<PendingClose>,
    overlay_refresh: Instant,
    browser_icons: BrowserIcons,
}

impl App {
    fn synchronize(&mut self) -> Result<()> {
        if self.awaiting_workspace_activation {
            return Ok(());
        }
        for pid in self.tracker.synchronize()? {
            self.history.forget(pid);
        }
        self.history.prune_windows(&self.tracker.live_windows());
        self.discover()
    }

    fn discover(&mut self) -> Result<()> {
        if !self.awaiting_workspace_activation
            && let DiscoveryState::Ready {
                restart,
                ref mut retry_at,
            } = self.scan
        {
            *retry_at = None;
            let targets = self.tracker.discovery_targets();
            if !targets.is_empty() {
                self.discovery.submit(targets, restart)?;
                self.scan = DiscoveryState::Running;
            }
        }
        Ok(())
    }

    fn suspend_workspace(&mut self) -> Result<()> {
        self.awaiting_workspace_activation = true;
        self.scan.restart();
        self.history.cancel_focus();
        self.action(Action::Cancel)
    }

    fn discovered(&mut self, windows: Vec<discovery::RemoteWindow>) {
        // The serial worker finishes its old batch before accepting the restart.
        if self.awaiting_workspace_activation || !matches!(self.scan, DiscoveryState::Running) {
            return;
        }
        self.browser_icons.changed();
        for window in windows {
            if let Err(error) = self.tracker.discovered(window) {
                eprintln!("tiny-switcher: adopt discovered window: {error:#}");
            }
        }
        self.overlay_refresh = Instant::now();
    }

    fn discovery_finished(&mut self, more: bool) {
        let restart = matches!(self.scan, DiscoveryState::Retiring);
        let retry_at = (!self.awaiting_workspace_activation && (more || restart))
            .then(|| Instant::now() + DISCOVERY_PAUSE);
        self.scan = DiscoveryState::Ready { restart, retry_at };
    }

    fn resume_workspace(&mut self) -> Result<()> {
        eprintln!("tiny-switcher: refreshing window discovery and preview inventory");
        self.scan.restart();
        self.tracker.resume();
        self.browser_icons.invalidate();
        self.ui.reset_previews()?;
        let pids: Vec<_> = self.tracker.apps.keys().copied().collect();
        for pid in pids {
            if let Err(error) = self.tracker.refresh(pid) {
                eprintln!("tiny-switcher: workspace recovery PID {pid}: {error:#}");
            }
        }
        self.synchronize()?;
        self.overlay_refresh = Instant::now();
        eprintln!(
            "tiny-switcher: workspace recovery: {} apps, {} tracked windows",
            self.tracker.apps.len(),
            self.tracker
                .apps
                .values()
                .map(|app| app.windows.len())
                .sum::<usize>()
        );
        Ok(())
    }
}

pub fn run() -> Result<()> {
    let _lock = state_lock("instance.lock")
        .context("tiny-switcher is already running or its instance lock is unavailable")?;
    install_signal_handlers()?;
    let (sender, receiver) = sync_channel(EVENT_CAPACITY);
    EVENTS
        .set(sender.clone())
        .map_err(|_| anyhow::anyhow!("Event channel already initialized"))?;
    let workspace = native::WorkspaceObserver::new()?;
    let mut app = App {
        tracker: native::Tracker::default(),
        history: History::default(),
        session: None,
        pending_actions: VecDeque::new(),
        ui: ui::Ui::start(sender.clone())?,
        discovery: discovery::Discovery::start(sender.clone()),
        scan: DiscoveryState::Ready {
            restart: false,
            retry_at: None,
        },
        awaiting_workspace_activation: false,
        pending_close: None,
        overlay_refresh: Instant::now(),
        browser_icons: BrowserIcons::start(sender.clone())?,
    };
    if !native::Permissions::read().accessibility {
        native::Permission::Accessibility.request();
    }
    let mut last_permissions = None;
    let mut retry_tap_at = Instant::now();
    let tap = loop {
        workspace.pump_events(PERMISSION_POLL)?;
        if STOP.load(Ordering::Relaxed) {
            return Ok(());
        }
        let permissions = native::Permissions::read();
        let changed = last_permissions != Some(permissions);
        if changed {
            eprintln!(
                "tiny-switcher: permissions for core PID {}: Accessibility={}, passive-listening access={}",
                std::process::id(),
                permissions.accessibility,
                permissions.listen_access
            );
        }
        let attempt_tap = permissions.accessibility && (changed || Instant::now() >= retry_tap_at);
        if attempt_tap {
            if let Some(tap) = input::start(sender.clone())? {
                last_permissions = Some(permissions);
                break tap;
            }
            eprintln!("tiny-switcher: macOS refused to create the hotkey event tap; retrying");
            retry_tap_at = Instant::now() + TAP_RETRY;
        }
        if changed || attempt_tap {
            app.ui.permissions(permissions, permissions.accessibility)?;
            app.ui.error(permissions.missing_message(permissions.accessibility).unwrap_or(
                "Cannot create the hotkey event tap despite reported permissions. Restart tiny-switcher; if this persists, choose \"Allow control of this Mac...\" in its menu bar menu.",
            ))?;
            last_permissions = Some(permissions);
        }
        for event in receiver.try_iter().take(EVENT_BATCH) {
            match event {
                Event::UiClosed => return Ok(()),
                Event::RequestPermission(permission) => permission.request(),
                Event::RequestFaviconAccess => app.browser_icons.request_access()?,
                Event::Favicons(loaded) => app.browser_icons.loaded(&mut app.ui, loaded)?,
                _ => {}
            }
        }
    };
    let outcome = (|| -> Result<()> {
        let mut hotkeys = hotkeys::Hotkeys::start(sender.clone())?;
        app.ui.permissions(native::Permissions::read(), false)?;
        app.ui.hide()?;
        objc::rc::autoreleasepool(|| -> Result<()> {
            app.synchronize()?;
            if let Some(pid) = native::frontmost()? {
                app.observe_frontmost(pid, native::focused(pid));
            }
            Ok(())
        })?;
        eprintln!(
            "tiny-switcher {VERSION} (build {BUILD}): ready (PID {}); Cmd-Tab all windows, Cmd-` app windows, Shift reverses, Escape cancels",
            std::process::id()
        );
        let mut reconciliation = Instant::now();
        while !STOP.load(Ordering::Relaxed) {
            objc::rc::autoreleasepool(|| -> Result<()> {
                workspace.pump_events(EVENT_POLL)?;
                hotkeys.poll(app.session.is_some())?;
                if STOP.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let mut refresh = HashSet::new();
                let mut synchronized = false;
                let mut resume_workspace = false;
                let Some(batch) = running_batch(receiver.try_iter()) else {
                    STOP.store(true, Ordering::Relaxed);
                    return Ok(());
                };
                for event in batch {
                    if STOP.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    match event {
                        Event::Input(input) if input.is_cancelled() => {}
                        Event::Input(input) => {
                            hotkeys.finish_input(input);
                            if resume_workspace && !app.awaiting_workspace_activation {
                                app.resume_workspace()?;
                                resume_workspace = false;
                                reconciliation = Instant::now();
                            }
                            app.handle_input(input)?;
                        }
                        Event::Mouse(action) => {
                            if let Err(error) = app.mouse_action(action) {
                                eprintln!("tiny-switcher: mouse action: {error:#}");
                                if app.session.is_some() {
                                    app.ui.notice(&format!("{error:#}"))?;
                                } else {
                                    app.ui.error(&format!("{error:#}"))?;
                                }
                            }
                        }
                        Event::Layout {
                            generation,
                            columns,
                        } => {
                            if let Err(error) = app.layout(generation, columns) {
                                eprintln!("tiny-switcher: {error:#}");
                                app.cancel_session(Some(&format!("{error:#}")))?;
                            }
                        }
                        Event::Focus(pid, id) => {
                            if native::frontmost()? == Some(pid) && app.history.observe(pid, id) {
                                #[cfg(debug_assertions)]
                                eprintln!("tiny-switcher: observed focus PID {pid} window {id:?}");
                            }
                            if !app.tracker.queue_focused(pid, id) {
                                refresh.insert(pid);
                            }
                        }
                        Event::Activated {
                            pid,
                            window_id: id,
                            regular,
                        } => {
                            if regular && app.awaiting_workspace_activation {
                                app.awaiting_workspace_activation = false;
                                resume_workspace = true;
                            }
                            if app
                                .pending_close
                                .as_ref()
                                .is_some_and(|pending| pending.pid() != pid)
                            {
                                app.pending_close = None;
                            }
                            if native::frontmost()? == Some(pid)
                                && app.history.observe_activation(pid, id)
                            {
                                #[cfg(debug_assertions)]
                                eprintln!(
                                    "tiny-switcher: observed activation PID {pid} window {id:?}"
                                );
                            }
                            if !app.tracker.queue_focused(pid, id) {
                                refresh.insert(pid);
                            }
                        }
                        Event::WorkspaceSuspended => {
                            app.browser_icons.invalidate();
                            hotkeys.cancel();
                            resume_workspace = false;
                            app.suspend_workspace()?;
                        }
                        Event::WorkspaceResumed => resume_workspace = true,
                        Event::UserInteraction => {
                            app.pending_close = None;
                            app.history.cancel_focus();
                        }
                        Event::Refresh(pid) => {
                            refresh.insert(pid);
                        }
                        Event::ApplicationsChanged => {
                            if !resume_workspace && !synchronized {
                                app.synchronize()?;
                                synchronized = true;
                            }
                        }
                        Event::Terminated(pid) => {
                            app.history.forget(pid);
                            app.tracker.apps.remove(&pid);
                            app.browser_icons.changed();
                        }
                        Event::UiClosed => unreachable!("filtered by running_batch"),
                        Event::RequestPermission(permission) => permission.request(),
                        Event::Discovered(windows) => app.discovered(windows),
                        Event::DiscoveryFinished { more } => app.discovery_finished(more),
                        Event::ReopenFinished(generation, error) => {
                            if let Some(message) = error {
                                app.report_activation_error(generation, &message)?;
                            }
                        }
                        Event::Favicons(loaded) => app.browser_icons.loaded(&mut app.ui, loaded)?,
                        Event::RequestFaviconAccess => app.browser_icons.request_access()?,
                        Event::FaviconBatchDrained(generation) => {
                            app.browser_icons.drained(generation)
                        }
                        Event::RetryFavicons(generation, page_id) => {
                            app.browser_icons
                                .retry(&app.ui, generation, page_id, Instant::now());
                        }
                        Event::BrowserDocument(document) => app.browser_icons.document(document),
                    }
                    if STOP.load(Ordering::Relaxed) {
                        return Ok(());
                    }
                    app.drain_actions()?;
                }
                if STOP.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if app.check_layout_timeout(Instant::now())? {
                    hotkeys.cancel();
                }
                if resume_workspace && !app.awaiting_workspace_activation {
                    app.resume_workspace()?;
                    reconciliation = Instant::now();
                }
                if matches!(app.scan, DiscoveryState::Ready {retry_at: Some(due), ..} if Instant::now() >= due)
                {
                    app.discover()?;
                }
                app.check_focus_transition()?;
                if !app.awaiting_workspace_activation {
                    let was_reconciling = app.tracker.is_reconciling();
                    if app.tracker.reconcile() {
                        app.browser_icons.changed();
                    }
                    if was_reconciling && !app.tracker.is_reconciling() {
                        reconciliation = Instant::now();
                        app.overlay_refresh = Instant::now() + OVERLAY_REFRESH;
                        app.discover()?;
                    }
                    for pid in refresh {
                        app.browser_icons.changed();
                        if let Err(error) = app.tracker.refresh(pid) {
                            eprintln!("tiny-switcher: refresh PID {pid}: {error:#}");
                        }
                    }
                }
                if let Err(error) = app.check_closed_window() {
                    app.pending_close = None;
                    eprintln!("tiny-switcher: close handoff: {error:#}");
                    app.ui.error(&format!(
                        "Cannot switch after closing the last window: {error:#}"
                    ))?;
                }
                if let Err(error) = app.refresh_overlay() {
                    eprintln!("tiny-switcher: refresh overlay: {error:#}");
                    app.ui
                        .notice(&format!("Cannot update switcher: {error:#}"))?;
                }
                if let Some(session) = app.session.as_ref() {
                    app.ui
                        .reveal(session, Instant::now(), hotkeys::command_down())?;
                }
                app.browser_icons.tick(
                    &mut app.tracker,
                    &mut app.ui,
                    app.session.as_ref(),
                    Instant::now(),
                )?;
                // Reconcile application lifecycle only, not a substitute for focus notifications.
                if !app.tracker.is_reconciling() && reconciliation.elapsed() >= RECONCILE_INTERVAL {
                    let permissions = native::Permissions::read();
                    if last_permissions != Some(permissions) {
                        app.ui.permissions(permissions, false)?;
                        last_permissions = Some(permissions);
                    }
                    app.synchronize()?;
                    reconciliation = Instant::now();
                }
                Ok(())
            })?;
        }
        Ok(())
    })();
    STOP.store(true, Ordering::Relaxed);
    tap.join()
        .map_err(|_| anyhow::anyhow!("Event tap thread panicked"))?;
    outcome
}

#[cfg(test)]
#[path = "../../tests/src/app.rs"]
mod tests;

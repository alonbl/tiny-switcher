use crate::model::{PageId, SessionGeneration};
mod candidates;
mod close_handoff;
mod focus;
mod switching;

use close_handoff::PendingClose;

use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};

use crate::browser_icons::BrowserIcons;
use crate::input::Action;
use crate::model::History;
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
static FAILURE: OnceLock<anyhow::Error> = OnceLock::new();

pub(crate) fn fail(error: anyhow::Error) {
    record_failure(&FAILURE, &STOP, error);
}

fn record_failure(
    reason: &OnceLock<anyhow::Error>,
    stop: &std::sync::atomic::AtomicBool,
    error: anyhow::Error,
) {
    // A full event queue must not prevent the core from learning why it stopped.
    let _ = reason.set(error);
    stop.store(true, Ordering::Release);
}

fn shutdown_result(reason: &OnceLock<anyhow::Error>, outcome: Result<()>) -> Result<()> {
    match (reason.get(), outcome) {
        (None, result) => result,
        (Some(error), Ok(())) => Err(anyhow::anyhow!("{error:#}")),
        (Some(error), Err(other)) => Err(other.context(format!("{error:#}"))),
    }
}
const EVENT_BATCH: usize = 256;
const EVENT_CAPACITY: usize = 1024;
const DISCOVERY_PAUSE: Duration = Duration::from_millis(50);
const PERMISSION_POLL: Duration = Duration::from_millis(100);
const TAP_RETRY: Duration = Duration::from_secs(2);
const EVENT_POLL: Duration = Duration::from_millis(20);
const OVERLAY_REFRESH: Duration = Duration::from_millis(500);
const RECONCILE_INTERVAL: Duration = Duration::from_secs(2);

pub(crate) enum Event {
    TapDiagnostic(anyhow::Error),
    Input(input::Input),
    Mouse(ui::MouseAction),
    MouseDispatched(SessionGeneration, u64, i64),
    Highlighted(SessionGeneration, u64, u64),
    Layout {
        generation: SessionGeneration,
        columns: NonZeroUsize,
        frame: [f64; 4],
        presented_ns: Option<u64>,
        checked_mouse_down_ns: Option<u64>,
    },
    Focus(i32, Result<native::Focus>),
    Activated {
        pid: i32,
        regular: bool,
    },
    WorkspaceSuspended(crate::model::InputSequence),
    WorkspaceResumed,
    LeftDown(
        crate::model::InputSequence,
        u64,
        i64,
        core_graphics::geometry::CGPoint,
    ),
    UserInteraction,
    Refresh(i32),
    ApplicationsChanged,
    Terminated(i32),
    RequestPermission(native::Permission),
    ResetPermissions,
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
        fail(anyhow::anyhow!("Native event queue full or closed"));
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
    activation_read: Option<native::ActivationRead>,
    history: History,
    switching: switching::Switching,
    ui: ui::Ui,
    discovery: discovery::Discovery,
    scan: DiscoveryState,
    awaiting_workspace_activation: bool,
    pending_close: Option<PendingClose>,
    browser_icons: BrowserIcons,
}

impl App {
    fn reset_permissions(&mut self) -> Result<()> {
        match native::Permissions::reset(std::process::Command::output) {
            Ok(()) => STOP.store(true, Ordering::Relaxed),
            Err(error) => self
                .ui
                .notice(&format!("Cannot remove permissions: {error:#}"))?,
        }
        Ok(())
    }

    fn stopping(&self) -> bool {
        STOP.load(Ordering::Relaxed) || self.ui.closed()
    }

    fn synchronize(&mut self) -> Result<()> {
        if self.awaiting_workspace_activation {
            return Ok(());
        }
        for pid in self.tracker.synchronize()? {
            self.forget_app(pid, native::frontmost)?;
        }
        self.history.prune_windows(&self.tracker.live_windows());
        self.reconcile_window_ranks();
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

    fn suspend_workspace(&mut self, sequence: crate::model::InputSequence) -> Result<()> {
        input::cancel_through(sequence);
        self.switching.navigation_pair = None;
        self.activation_read = None;
        self.awaiting_workspace_activation = true;
        self.scan.restart();
        self.history.settle_focus(None);
        self.action(Action::Cancel)
    }

    fn discovered(&mut self, windows: Vec<discovery::RemoteWindow>) {
        // The serial worker finishes its old batch before accepting the restart.
        if self.awaiting_workspace_activation || !matches!(self.scan, DiscoveryState::Running) {
            return;
        }
        for window in windows {
            if let Err(error) = self.tracker.discovered(window) {
                eprintln!("tiny-switcher: adopt discovered window: {error:#}");
            }
        }
    }

    fn discovery_finished(&mut self, more: bool, now: Instant) {
        let restart = matches!(self.scan, DiscoveryState::Retiring);
        let retry_at = (!self.awaiting_workspace_activation && (more || restart))
            .then_some(now + DISCOVERY_PAUSE);
        self.scan = DiscoveryState::Ready { restart, retry_at };
    }

    fn workspace_resumed(&mut self, batch: &mut EventBatch, front: Option<i32>) {
        batch.resume_workspace = true;
        // Display wake need not produce an activation. Keep waiting if the
        // login window, rather than a tracked regular app, is still frontmost.
        if self.awaiting_workspace_activation
            && let Some(pid) = front
            && self.tracker.apps.contains_key(&pid)
        {
            self.awaiting_workspace_activation = false;
            self.activation_read = Some(native::ActivationRead::new(pid));
        }
    }

    fn resume_workspace(&mut self) -> Result<()> {
        eprintln!("tiny-switcher: refreshing window discovery and preview inventory");
        self.scan.restart();
        self.tracker.resume();
        self.browser_icons.invalidate();
        self.ui.reset_previews()?;
        let pids: Vec<_> = self.tracker.apps.keys().copied().collect();
        for pid in pids {
            self.tracker.queue_refresh(pid);
        }
        self.synchronize()?;
        self.switching.overlay_refresh = Instant::now();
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

#[derive(Default)]
struct EventBatch {
    refresh: HashSet<i32>,
    synchronized: bool,
    resume_workspace: bool,
}

struct Maintenance {
    reconciliation: Instant,
    last_permissions: Option<native::Permissions>,
}

impl App {
    fn sync_membership(&mut self, batch: &mut EventBatch) -> Result<()> {
        if !batch.resume_workspace && !batch.synchronized {
            self.synchronize()?;
            batch.synchronized = true;
        }
        Ok(())
    }

    fn queue_focus(&mut self, batch: &mut EventBatch, pid: i32, id: Option<u32>) {
        if !self.tracker.queue_focused(pid, id) {
            batch.refresh.insert(pid);
        }
    }

    fn activated(
        &mut self,
        batch: &mut EventBatch,
        pid: i32,
        regular: bool,
        front: Option<i32>,
    ) -> Result<()> {
        if regular && !self.tracker.apps.contains_key(&pid) {
            self.sync_membership(batch)?;
        }
        // An intervening activation cancels Cmd-W even if the source is frontmost again.
        self.pending_close.take_if(|pending| pending.pid() != pid);
        if front != Some(pid) || (self.awaiting_workspace_activation && !regular) {
            return Ok(());
        }
        self.interrupt_startup(front)?;
        self.switching
            .navigation_pair
            .take_if(|pair| pair.cursor.pid != pid);
        if regular && self.awaiting_workspace_activation {
            self.awaiting_workspace_activation = false;
            batch.resume_workspace = true;
        }
        self.observe_app_activation(pid, regular);
        self.activation_read = regular.then(|| native::ActivationRead::new(pid));
        self.tracker.prioritize_startup(pid);
        Ok(())
    }

    fn observe_app_activation(&mut self, pid: i32, regular: bool) {
        if regular
            && let Some(app) = self.tracker.apps.get(&pid)
            && app.windows.is_empty()
            && (self.tracker.initializing(pid) || !self.tracker.app_windows_closed(pid))
        {
            self.history.observe_loading(pid);
        } else {
            self.history.observe_activation(pid, None);
        }
    }

    fn reconcile_window_ranks(&mut self) {
        self.history.reconcile_window_ranks(
            |pid| {
                self.tracker
                    .apps
                    .get(&pid)
                    .into_iter()
                    .flat_map(|app| app.windows.iter().map(|window| window.key))
            },
            |pid| self.tracker.app_windows_closed(pid),
        );
    }

    fn observe_focus(&mut self, batch: &mut EventBatch, pid: i32, id: Option<u32>) {
        self.tracker.cancel_focus_recovery(pid);
        // A newer notification supersedes any AX element retained by the first step.
        let conflicting = self
            .history
            .transition
            .target()
            .is_some_and(|target| target.pid == pid && Some(target.id) != id);
        self.activation_read = (id.is_none()
            || (conflicting && self.switching.awaiting_focus(pid)))
        .then(|| native::ActivationRead::new(pid));
        if !conflicting {
            self.confirm_key_window(pid, id);
        }
        if self.history.observe(pid, id) {
            if self.history.transition.target().is_none() {
                self.switching.navigation_pair = None;
            }
            #[cfg(debug_assertions)]
            eprintln!("tiny-switcher: observed focus PID {pid} window {id:?}");
        }
        self.queue_focus(batch, pid, id);
    }

    fn advance_activation(&mut self, batch: &mut EventBatch) -> Result<()> {
        use std::ops::ControlFlow::{Break, Continue};
        // A windowless AX result needs the completed foreground inventory to
        // decide whether a sole visible window represents the app.
        let Some(read) = self.activation_read.take_if(|read| {
            !self.switching.awaiting_focus(read.pid) || !self.tracker.initializing(read.pid)
        }) else {
            return Ok(());
        };
        let pid = read.pid;
        if native::frontmost()? != Some(pid) {
            return Ok(());
        }
        match read.step() {
            Ok(Continue(next)) => self.activation_read = Some(next),
            Ok(Break(focus)) if native::frontmost()? == Some(pid) => {
                let id = focus.window_id();
                if id.is_none() {
                    match self.tracker.visible_representative(pid) {
                        Ok(Some(key)) => {
                            if native::frontmost()? != Some(pid) {
                                return Ok(());
                            }
                            self.history.observe_representative(key);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            eprintln!("tiny-switcher: visible windows for PID {pid}: {error:#}")
                        }
                    }
                }
                self.tracker.cancel_focus_recovery(pid);
                if self.switching.awaiting_focus(pid) {
                    self.observe_navigation_pair(pid, id);
                } else {
                    self.confirm_key_window(pid, id);
                }
                self.history.observe_activation(pid, id);
                self.queue_focus(batch, pid, id);
            }
            Ok(Break(_)) => {}
            Err(error) => {
                eprintln!("tiny-switcher: focused window for {pid}: {error:#}");
                self.history.invalidate_focus(pid);
                self.tracker.request_focus_recovery(pid);
                batch.refresh.insert(pid);
            }
        }
        Ok(())
    }

    fn handle_mouse_action(&mut self, action: ui::MouseAction) -> Result<()> {
        if let Err(error) = self.mouse_action(action) {
            eprintln!("tiny-switcher: mouse action: {error:#}");
            if self.switching.session().is_some() {
                self.ui.notice(&format!("{error:#}"))?;
            } else {
                self.ui.error(&format!("{error:#}"))?;
            }
        }
        Ok(())
    }

    fn handle_event(
        &mut self,
        event: Event,
        batch: &mut EventBatch,
        hotkeys: &mut impl hotkeys::GestureControl,
        maintenance: &mut Maintenance,
    ) -> Result<bool> {
        match event {
            Event::TapDiagnostic(error) => eprintln!("tiny-switcher: {error:#}"),
            Event::Input(input) if input.is_cancelled() => {}
            Event::Input(input) => {
                hotkeys.finish_input(input);
                if self.take_workspace_recovery(batch) {
                    self.resume_workspace()?;
                    maintenance.reconciliation = Instant::now();
                }
                self.handle_input(input)?;
            }
            Event::Highlighted(generation, revision, uptime_ns) => {
                self.ui.highlighted(generation, revision, uptime_ns);
            }
            Event::Mouse(action) => {
                if self.ui.accepts(action.generation)
                    && let Some(action) = self
                        .switching
                        .wait_for_mouse_up(action, native::left_button_down)
                {
                    self.handle_mouse_action(action)?;
                }
            }
            Event::MouseDispatched(generation, timestamp, number) => {
                if self.ui.accepts(generation) {
                    self.switching.mouse_dispatched(timestamp, number);
                }
            }
            Event::Layout {
                generation,
                columns,
                frame,
                presented_ns,
                checked_mouse_down_ns,
            } => {
                if self.ui.accepts(generation)
                    && let Some(presented_ns) = presented_ns
                {
                    self.switching.set_panel_frame(frame, presented_ns);
                    if let Some(timestamp) = checked_mouse_down_ns {
                        self.switching.layout_checked(timestamp);
                    }
                }
                if let Err(error) = self.layout(generation, columns, Instant::now()) {
                    eprintln!("tiny-switcher: {error:#}");
                    self.cancel_session(Some(&format!("{error:#}")))?;
                }
            }
            // AX observers can still report the pre-sleep window while suspended.
            Event::Focus(..) if self.awaiting_workspace_activation => {}
            Event::Focus(pid, Err(error)) => {
                eprintln!("tiny-switcher: unresolved focus PID {pid}: {error:#}");
                if native::frontmost()? == Some(pid) {
                    self.retry_focus(batch, pid);
                }
            }
            Event::Focus(pid, Ok(focus)) => {
                let id = focus.window_id();
                if native::frontmost()? == Some(pid) {
                    self.observe_focus(batch, pid, id);
                } else {
                    self.queue_focus(batch, pid, id);
                }
            }
            Event::Activated { pid, regular } => {
                self.activated(batch, pid, regular, native::frontmost()?)?;
            }
            Event::WorkspaceSuspended(sequence) => {
                self.browser_icons.invalidate();
                // The registered hotkey poll also observes this cutoff. A newer
                // press may already be held by the time we drain this event.
                batch.resume_workspace = false;
                self.suspend_workspace(sequence)?;
            }
            Event::WorkspaceResumed => self.workspace_resumed(batch, native::frontmost()?),
            Event::LeftDown(sequence, timestamp, number, point) => {
                let outside = !self.switching.active() && !self.awaiting_workspace_activation;
                self.user_interaction(native::frontmost)?;
                if outside {
                    self.watch_mouse_close(Instant::now());
                }
                if let Err(error) = self.switching.pointer_down(
                    sequence,
                    timestamp,
                    number,
                    Instant::now(),
                    self.ui.visible().then_some(point),
                ) {
                    hotkeys.cancel();
                    self.cancel_session(Some(&format!("{error:#}")))?;
                } else if self.ui.visible() && self.switching.session().is_some() {
                    self.ui.check_click(timestamp)?;
                }
            }
            Event::UserInteraction => self.user_interaction(native::frontmost)?,
            Event::Refresh(pid) => {
                batch.refresh.insert(pid);
            }
            Event::ApplicationsChanged => self.sync_membership(batch)?,
            Event::Terminated(pid) => {
                self.tracker.remove_app(pid);
                self.forget_app(pid, native::frontmost)?;
                self.browser_icons.changed();
            }
            Event::UiClosed => return Ok(false),
            Event::RequestPermission(permission) => permission.request(),
            Event::ResetPermissions => self.reset_permissions()?,
            Event::Discovered(windows) => self.discovered(windows),
            Event::DiscoveryFinished { more } => self.discovery_finished(more, Instant::now()),
            Event::ReopenFinished(generation, error) => {
                if let Some(message) = error {
                    self.report_activation_error(generation, &message)?;
                }
            }
            Event::Favicons(loaded) => self.browser_icons.loaded(&mut self.ui, loaded)?,
            Event::RequestFaviconAccess => self.browser_icons.request_access()?,
            Event::FaviconBatchDrained(generation) => self.browser_icons.drained(generation),
            Event::RetryFavicons(generation, page_id) => {
                self.browser_icons
                    .retry(&self.ui, generation, page_id, Instant::now());
            }
            Event::BrowserDocument(document) => self.browser_icons.document(document),
        }

        // A later event in this batch can commit a switch before finish_batch.
        if !self.awaiting_workspace_activation {
            for pid in batch.refresh.drain() {
                self.tracker.queue_refresh(pid);
            }
        }
        Ok(true)
    }

    fn take_workspace_recovery(&mut self, batch: &mut EventBatch) -> bool {
        // A verified Cmd-W can be the first interaction after display sleep,
        // without a new activation for the same foreground app.
        if self.awaiting_workspace_activation && self.pending_close.is_some() {
            self.awaiting_workspace_activation = false;
            batch.resume_workspace = true;
        }
        !self.awaiting_workspace_activation && std::mem::take(&mut batch.resume_workspace)
    }

    fn finish_batch(
        &mut self,
        mut batch: EventBatch,
        hotkeys: &mut impl hotkeys::GestureControl,
        maintenance: &mut Maintenance,
        now: Instant,
    ) -> Result<()> {
        while let Some(action) = self.switching.released_selection(native::left_button_down) {
            self.handle_mouse_action(action)?;
            self.drain_actions()?;
        }
        if self.switching.expire_click(now) {
            self.drain_actions()?;
        }
        if self.check_gesture_timeout(now)? {
            hotkeys.cancel();
        }
        if self.take_workspace_recovery(&mut batch) {
            self.resume_workspace()?;
            maintenance.reconciliation = Instant::now();
        }
        if matches!(self.scan, DiscoveryState::Ready {retry_at: Some(due), ..} if now >= due) {
            self.discover()?;
        }
        self.check_focus_transition(now, native::frontmost, |pid| {
            native::focused(pid).map(native::Focus::window_id)
        })?;
        if !self.awaiting_workspace_activation {
            self.advance_activation(&mut batch)?;
            for pid in batch.refresh {
                self.tracker.queue_refresh(pid);
            }
            self.prioritize_pending_switch();
            let revision = self.tracker.revision();
            let result = self.tracker.reconcile();
            self.reconcile_closed_windows(result.newly_closed, native::frontmost)?;
            if revision != self.tracker.revision() {
                self.reconcile_window_ranks();
            }
            if result.browser_metadata_changed {
                self.browser_icons.changed();
            }
            self.resume_startup(Instant::now())?;
            if result.sweep_completed {
                maintenance.reconciliation = Instant::now();
                self.discover()?;
            }
        }

        Ok(())
    }

    fn maintain(
        &mut self,
        maintenance: &mut Maintenance,
        now: Instant,
        command_down: impl FnOnce() -> bool,
        mut events_waiting: impl FnMut() -> bool,
    ) -> Result<()> {
        if self.stopping() {
            return Ok(());
        }
        if let Some((target, generation, expires)) =
            self.history.transition.take_coverage_check(now)
            && generation == self.ui.generation()
            && !self.switching.active()
            && self.pending_close.is_none()
            && let Err(error) = native::raise_if_covered(target, || {
                !self.stopping() && Instant::now() < expires && !events_waiting()
            })
        {
            eprintln!("tiny-switcher: checking coverage of {target:?}: {error:#}");
        }
        if let Err(error) = self.check_closed_window(now, events_waiting) {
            eprintln!("tiny-switcher: close handoff: {error:#}");
            self.ui.error(&format!(
                "Cannot switch after closing the last window: {error:#}"
            ))?;
        }
        if let Err(error) = self.refresh_overlay(now) {
            eprintln!("tiny-switcher: refresh overlay: {error:#}");
            self.ui
                .notice(&format!("Cannot update switcher: {error:#}"))?;
        }
        if let Some(session) = self.switching.session() {
            self.ui.reveal(session, now, command_down())?;
        }
        self.browser_icons.tick(
            &mut self.tracker,
            &mut self.ui,
            self.switching.session(),
            now,
        )?;
        // Reconcile application lifecycle only, not a substitute for focus notifications.
        if !self.tracker.is_reconciling()
            && now.saturating_duration_since(maintenance.reconciliation) >= RECONCILE_INTERVAL
        {
            let permissions = native::Permissions::read();
            if maintenance.last_permissions != Some(permissions) {
                self.ui.permissions(permissions, false)?;
                maintenance.last_permissions = Some(permissions);
            }
            self.synchronize()?;
            maintenance.reconciliation = Instant::now();
        }

        Ok(())
    }
}

pub fn run() -> Result<()> {
    shutdown_result(&FAILURE, run_core())
}

fn run_core() -> Result<()> {
    let lock = state_lock("instance.lock")
        .context("tiny-switcher is already running or its instance lock is unavailable")?;
    install_signal_handlers()?;
    let (sender, receiver) = sync_channel(EVENT_CAPACITY);
    EVENTS
        .set(sender.clone())
        .map_err(|_| anyhow::anyhow!("Event channel already initialized"))?;
    let workspace = native::WorkspaceObserver::new()?;
    let mut app = App {
        tracker: native::Tracker::default(),
        activation_read: None,
        history: History::default(),
        switching: switching::Switching::new(),
        ui: ui::Ui::start(sender.clone(), &lock)?,
        discovery: discovery::Discovery::start(sender.clone()),
        scan: DiscoveryState::Ready {
            restart: false,
            retry_at: None,
        },
        awaiting_workspace_activation: false,
        pending_close: None,
        browser_icons: BrowserIcons::start(sender.clone())?,
    };
    if let Some((tap, permissions)) = acquire_input(&mut app, &workspace, &sender, &receiver)? {
        let outcome = run_events(&mut app, &workspace, sender, &receiver, permissions);
        STOP.store(true, Ordering::Relaxed);
        tap.join()
            .map_err(|_| anyhow::anyhow!("Event tap thread panicked"))?;
        outcome?;
    }
    app.ui.shutdown()
}

fn acquire_input(
    app: &mut App,
    workspace: &native::WorkspaceObserver,
    sender: &SyncSender<Event>,
    receiver: &Receiver<Event>,
) -> Result<Option<(std::thread::JoinHandle<()>, native::Permissions)>> {
    if !native::Permissions::read().accessibility {
        native::Permission::Accessibility.request();
    }
    let mut last_permissions = None;
    let mut retry_tap_at = Instant::now();
    loop {
        workspace.pump_events(PERMISSION_POLL)?;
        if app.stopping() {
            return Ok(None);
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
                return Ok(Some((tap, permissions)));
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
                Event::UiClosed => return Ok(None),
                Event::RequestPermission(permission) => permission.request(),
                Event::ResetPermissions => {
                    app.reset_permissions()?;
                    if app.stopping() {
                        return Ok(None);
                    }
                }
                Event::RequestFaviconAccess => app.browser_icons.request_access()?,
                Event::Favicons(loaded) => app.browser_icons.loaded(&mut app.ui, loaded)?,
                _ => {}
            }
        }
    }
}

fn run_events(
    app: &mut App,
    workspace: &native::WorkspaceObserver,
    sender: SyncSender<Event>,
    receiver: &Receiver<Event>,
    permissions: native::Permissions,
) -> Result<()> {
    let mut hotkeys = hotkeys::Hotkeys::start(sender)?;
    app.ui.permissions(native::Permissions::read(), false)?;
    app.ui.hide()?;
    objc::rc::autoreleasepool(|| -> Result<()> {
        app.synchronize()?;
        if let Some(pid) = native::frontmost()? {
            app.tracker.prioritize_startup(pid);
            app.observe_frontmost(pid, native::focused(pid).map(native::Focus::window_id));
        }
        Ok(())
    })?;
    eprintln!(
        "tiny-switcher {VERSION} (build {BUILD}): ready (PID {}); Cmd-Tab all windows, Cmd-` app windows, Shift reverses, Escape cancels",
        std::process::id()
    );
    let mut maintenance = Maintenance {
        reconciliation: Instant::now(),
        last_permissions: Some(permissions),
    };
    let mut deferred = None;
    while !app.stopping() {
        objc::rc::autoreleasepool(|| -> Result<()> {
            workspace.pump_events(EVENT_POLL)?;
            if app.stopping() {
                return Ok(());
            }
            hotkeys.poll(app.switching.active())?;
            let mut batch = EventBatch::default();
            let events = deferred.take().into_iter().chain(receiver.try_iter());
            for event in events.take(EVENT_BATCH) {
                if app.stopping()
                    || !app.handle_event(event, &mut batch, &mut hotkeys, &mut maintenance)?
                    || app.stopping()
                {
                    return Ok(());
                }
                app.drain_actions()?;
            }
            if !app.stopping() {
                app.finish_batch(batch, &mut hotkeys, &mut maintenance, Instant::now())?;
                app.maintain(
                    &mut maintenance,
                    Instant::now(),
                    hotkeys::command_down,
                    || {
                        deferred = receiver.try_recv().ok();
                        deferred.is_some()
                    },
                )?;
            }
            Ok(())
        })?;
    }
    hotkeys.shutdown()
}

#[cfg(test)]
#[path = "../../tests/src/app.rs"]
mod tests;

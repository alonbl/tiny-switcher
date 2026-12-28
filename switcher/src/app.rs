use std::collections::{HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::time::{Duration, Instant};

use crate::input::{Action, Input};
use crate::model::{Direction, Entry, History, LayoutUpdate, Mode, Session, WindowKey};
use crate::{discovery, favicons, hotkeys, input, native, ui};
use anyhow::{Context, Result, bail};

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

pub(crate) enum Event {
    Input(input::Input),
    Mouse(ui::MouseAction),
    Layout {
        generation: u64,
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
    ReopenFinished(u64, Option<String>),
    Favicons(favicons::Loaded),
    RequestFaviconAccess,
    RetryFavicons(u64),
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

struct App {
    tracker: native::Tracker,
    history: History,
    session: Option<Session>,
    pending_actions: VecDeque<Input>,
    ui: ui::Ui,
    discovery: discovery::Discovery,
    discovery_pending: bool,
    discovery_restart: bool,
    discovery_retry_at: Option<Instant>,
    awaiting_workspace_activation: bool,
    focus_deadline: Option<(Instant, u64)>,
    pending_close: Option<PendingClose>,
    overlay_refresh: Instant,
    favicons: favicons::Worker,
    favicon_request: Option<favicons::Request>,
    favicon_access_pending: bool,
    favicon_retry_at: Instant,
    favicon_reload_at: Option<Instant>,
}

struct PendingClose {
    window: native::Window,
    awaiting_inventory: bool,
    deadline: Instant,
    next_check: Instant,
}

impl App {
    fn observe_frontmost(&mut self, pid: i32, focused: Result<Option<u32>>) {
        let id = focused.unwrap_or_else(|error| {
            eprintln!("tiny-switcher: focused window for PID {pid}: {error:#}");
            None
        });
        self.history.observe_activation(pid, id);
    }

    fn synchronize(&mut self) -> Result<()> {
        if self.awaiting_workspace_activation {
            return Ok(());
        }
        for pid in self.tracker.synchronize()? {
            self.history.forget(pid);
        }
        for app in self.tracker.apps.values() {
            self.history
                .prune_windows(app.info.pid, &self.tracker.live_window_ids(app.info.pid));
        }
        self.discover()
    }

    fn discover(&mut self) -> Result<()> {
        if !self.awaiting_workspace_activation && !self.discovery_pending {
            self.discovery_retry_at = None;
            let targets = self.tracker.discovery_targets();
            if !targets.is_empty() {
                self.discovery.submit(targets, self.discovery_restart)?;
                self.discovery_restart = false;
                self.discovery_pending = true;
            }
        }
        Ok(())
    }

    fn suspend_workspace(&mut self) -> Result<()> {
        self.awaiting_workspace_activation = true;
        self.discovery_restart = true;
        self.discovery_retry_at = None;
        self.history.cancel_focus();
        self.focus_deadline = None;
        self.action(Action::Cancel)
    }

    fn discovered(&mut self, windows: Vec<discovery::RemoteWindow>) {
        // The serial worker finishes its old batch before accepting the restart.
        if self.awaiting_workspace_activation || self.discovery_restart {
            return;
        }
        for window in windows {
            if let Err(error) = self.tracker.discovered(window) {
                eprintln!("tiny-switcher: adopt discovered window: {error:#}");
            }
        }
        self.overlay_refresh = Instant::now();
    }

    fn discovery_finished(&mut self, more: bool) {
        self.discovery_pending = false;
        self.discovery_retry_at = (!self.awaiting_workspace_activation
            && (more || self.discovery_restart))
            .then(|| Instant::now() + Duration::from_millis(50));
    }

    fn resume_workspace(&mut self) -> Result<()> {
        eprintln!("tiny-switcher: refreshing window discovery and preview inventory");
        self.discovery_restart = true;
        self.tracker.resume();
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

    fn cycle(&mut self, mode: Mode, reverse: bool) -> Result<()> {
        if let Some(session) = self.session.as_mut().filter(|s| s.mode == mode) {
            session.navigate(if reverse {
                Direction::Left
            } else {
                Direction::Right
            })?;
            return self.ui.show(session);
        }
        if self.session.take().is_some() {
            self.ui.replace_session()?;
        }
        if self.awaiting_workspace_activation {
            // After unlock, loginwindow may remain frontmost until an app activates.
            self.awaiting_workspace_activation = false;
            self.resume_workspace()?;
        }
        let (front, focused) = if self.history.pending_focus().is_some() {
            self.history
                .current_focus()
                .map_or((None, None), |(pid, window)| (Some(pid), window))
        } else {
            let front = native::frontmost()?;
            if let Some(pid) = front
                && self.history.current_window(pid).is_none()
            {
                self.observe_frontmost(pid, native::focused(pid));
            }
            let focused = front.and_then(|pid| self.history.current_window(pid));
            (front, focused)
        };
        let mut entries = self.entries(mode, front);
        self.history
            .order(&mut entries, front.map(|pid| (pid, focused)));
        let current_present = entries
            .first()
            .is_some_and(|entry| front == Some(entry.pid) && focused == entry.window_id);
        self.session = Session::new(mode, entries, reverse, current_present);
        if let Some(session) = &self.session {
            #[cfg(debug_assertions)]
            eprintln!(
                "tiny-switcher: selected PID {} window {:?}; current PID {front:?} window {focused:?}",
                session.entries[session.selected].pid, session.entries[session.selected].window_id
            );
            self.ui.show(session)?;
            self.tracker.queue_browser_documents(session.scope_pid);
            self.favicon_retry_at = Instant::now();
        } else {
            self.ui.error(match mode {
                Mode::AllWindows => "No accessible windows or running applications",
                Mode::AppWindows => "No accessible windows in the frontmost application",
            })?;
        }
        Ok(())
    }

    fn entries(&self, mode: Mode, front: Option<i32>) -> Vec<Entry> {
        let mut entries = Vec::new();
        for app in self.tracker.apps.values() {
            if mode == Mode::AppWindows && front != Some(app.info.pid) {
                continue;
            }
            for window in &app.windows {
                entries.push(Entry {
                    pid: app.info.pid,
                    window_id: Some(window.key.id),
                    title: window.title.clone(),
                    app_name: app.info.name.clone(),
                    minimized: window.minimized,
                    closed: false,
                    fullscreen: window.fullscreen,
                });
            }
            if mode == Mode::AllWindows && app.windows.is_empty() {
                entries.push(Entry {
                    pid: app.info.pid,
                    window_id: None,
                    title: if app.info.hidden {
                        format!("{} (hidden)", app.info.name)
                    } else {
                        app.info.name.clone()
                    },
                    app_name: app.info.name.clone(),
                    minimized: false,
                    closed: self.tracker.app_windows_closed(app.info.pid),
                    fullscreen: None,
                });
            }
        }
        entries
    }

    fn action(&mut self, action: Action) -> Result<()> {
        self.apply_input(Input::new(action)?)
    }

    fn apply_input(&mut self, input: Input) -> Result<()> {
        let action = input.action;
        if self.session.is_none() && matches!(action, Action::Commit | Action::Confirm) {
            return Ok(());
        }
        if self.session.as_ref().is_some_and(Session::is_committing)
            && action != Action::Cancel
            && (!self.pending_actions.is_empty() || matches!(action, Action::Cycle(..)))
        {
            if self.pending_actions.len() >= 128 {
                bail!("Input queue full while awaiting the previous gesture's layout");
            }
            self.pending_actions.push_back(input);
            return Ok(());
        }
        self.pending_close = None;
        match action {
            Action::CloseRequested => {
                self.history.cancel_focus();
                self.focus_deadline = None;
                if self.session.is_none()
                    && let Some(pid) = native::frontmost()?
                    && let Some(app) = self.tracker.apps.get(&pid)
                    && let Some(window) = app.windows.iter().find(|window| {
                        self.history.current_window(pid) == Some(window.key.id)
                            || app.windows.len() == 1
                    })
                {
                    #[cfg(debug_assertions)]
                    eprintln!("tiny-switcher: watching Cmd-W closure of {:?}", window.key);
                    self.pending_close = Some(PendingClose {
                        window: window.clone(),
                        awaiting_inventory: false,
                        deadline: Instant::now() + Duration::from_secs(2),
                        next_check: Instant::now() + Duration::from_millis(100),
                    });
                }
                Ok(())
            }
            Action::Cycle(mode, reverse) => {
                let result = self.cycle(mode, reverse);
                input::acknowledge_cycle(input.sequence);
                result
            }
            Action::Navigate(direction) => {
                if let Some(session) = self.session.as_mut()
                    && session.navigate(direction)?
                {
                    self.ui.show(session)?;
                }
                Ok(())
            }
            Action::Cancel => self.cancel_session(None),
            Action::Commit | Action::Confirm => {
                if self.session.as_mut().is_some_and(Session::defer_commit) {
                    return Ok(());
                }
                let session = self.session.take();
                self.ui.hide()?;
                if let Some(session) = session
                    && let Some(selected) = session.entries.get(session.selected)
                {
                    #[cfg(debug_assertions)]
                    eprintln!(
                        "tiny-switcher: committing PID {} window {:?}",
                        selected.pid, selected.window_id
                    );
                    match selected.window_id {
                        Some(id) => {
                            let target = WindowKey {
                                pid: selected.pid,
                                id,
                            };
                            self.focus_window(target)?;
                        }
                        None => {
                            self.history.cancel_focus();
                            self.focus_deadline = None;
                            native::reopen(selected.pid, self.ui.generation())?;
                        }
                    }
                    // Requests do not change MRU. Only observed focus does.
                }
                Ok(())
            }
        }
    }

    fn mouse_action(&mut self, action: ui::MouseAction) -> Result<()> {
        if !self.ui.accepts(action.generation) {
            eprintln!("tiny-switcher: ignoring mouse action from a retired overlay");
            return Ok(());
        }
        let Some(session) = self.session.as_mut() else {
            return Ok(());
        };
        let Some(index) = session
            .entries
            .iter()
            .position(|entry| (entry.pid, entry.window_id) == (action.pid, action.window_id))
        else {
            eprintln!("tiny-switcher: ignoring mouse action for a retired tile");
            return Ok(());
        };
        self.pending_close = None;
        match action.command {
            ui::MouseCommand::Select => {
                input::cancel_through(action.sequence);
                self.pending_actions
                    .retain(|input| input.sequence > action.sequence);
                session.select(index);
                self.action(Action::Confirm)
            }
            ui::MouseCommand::Close => {
                session.close_requested = true;
                self.overlay_refresh = Instant::now();
                match action.window_id {
                    Some(id) => self.tracker.close(WindowKey {
                        pid: action.pid,
                        id,
                    }),
                    None => native::quit(action.pid),
                }
            }
        }
    }

    fn layout(&mut self, generation: u64, columns: NonZeroUsize) -> Result<()> {
        if self.ui.accepts(generation)
            && let Some(session) = self.session.as_mut()
        {
            match session.set_columns(columns) {
                LayoutUpdate::Commit => return self.action(Action::Commit),
                LayoutUpdate::SelectionChanged => self.ui.show(session)?,
                LayoutUpdate::Unchanged => {}
            }
        }
        Ok(())
    }

    fn cancel_session(&mut self, error: Option<&str>) -> Result<()> {
        let interrupted = self.session.take().is_some();
        match error {
            Some(message) => {
                // A failed commit already retired its session. Keep later gestures queued.
                if interrupted {
                    self.pending_actions.clear();
                    input::cancel_pending();
                }
                self.ui.error(message)
            }
            None => {
                self.pending_actions.clear();
                self.ui.hide()
            }
        }
    }

    fn handle_input(&mut self, input: Input) -> Result<()> {
        if let Err(error) = self.apply_input(input) {
            eprintln!("tiny-switcher: {error:#}");
            self.cancel_session(Some(&format!("{error:#}")))?;
        }
        Ok(())
    }

    fn drain_actions(&mut self) -> Result<()> {
        while !self.session.as_ref().is_some_and(Session::is_committing) {
            let Some(input) = self.pending_actions.pop_front() else {
                break;
            };
            self.handle_input(input)?;
        }
        Ok(())
    }

    fn check_layout_timeout(&mut self, now: Instant) -> Result<bool> {
        if !self
            .session
            .as_ref()
            .is_some_and(|session| session.layout_timed_out(now))
        {
            return Ok(false);
        }
        let message = "Switcher layout did not arrive within two seconds; switching cancelled";
        eprintln!("tiny-switcher: {message}");
        self.cancel_session(Some(message))?;
        Ok(true)
    }

    fn refresh_overlay(&mut self) -> Result<()> {
        let Some(session) = self.session.as_ref() else {
            return Ok(());
        };
        if Instant::now() < self.overlay_refresh {
            return Ok(());
        }
        let (mode, scope, close_requested) =
            (session.mode, session.scope_pid, session.close_requested);
        if close_requested && !self.tracker.is_reconciling() {
            self.synchronize()?;
        }
        let mut entries = self.entries(mode, scope);
        self.history.order(&mut entries, None);
        if let Some(session) = self.session.as_mut()
            && session.refresh(entries)
        {
            self.ui.show(session)?;
        }
        self.overlay_refresh = Instant::now() + Duration::from_millis(500);
        Ok(())
    }

    fn retry_favicons(&mut self, generation: u64, now: Instant) {
        if self.ui.accepts(generation) {
            self.favicon_reload_at
                .get_or_insert(now + Duration::from_millis(500));
        }
    }

    fn request_favicons(&mut self) -> Result<()> {
        if self.favicon_access_pending {
            if self.favicons.submit(favicons::Request {
                generation: 0,
                windows: Vec::new(),
            })? {
                self.favicon_access_pending = false;
            }
            return Ok(());
        }
        let Some(session) = &self.session else {
            self.favicon_request = None;
            return Ok(());
        };
        let now = Instant::now();
        if now >= self.favicon_retry_at {
            self.tracker.retry_browser_document(now, session.scope_pid);
            self.favicon_retry_at = Instant::now() + Duration::from_millis(50);
        }
        let mut windows = Vec::new();
        for entry in &session.entries {
            if let Some(app) = self.tracker.apps.get(&entry.pid)
                && let Some(browser) = app.info.browser
                && let Some(window) = app
                    .windows
                    .iter()
                    .find(|window| Some(window.key.id) == entry.window_id)
            {
                windows.push(favicons::WindowRequest {
                    key: window.key,
                    browser,
                    page_id: window.page_id,
                    url: window.document_url.clone(),
                    url_pending: window.document_url_pending(),
                });
            }
        }
        let request = favicons::Request {
            generation: self.ui.generation(),
            windows,
        };
        if !request.windows.is_empty()
            && (self.favicon_request.as_ref() != Some(&request)
                || self.favicon_reload_at.is_some_and(|due| now >= due))
            && self.favicons.submit(request.clone())?
        {
            self.favicon_request = Some(request);
            self.favicon_reload_at = None;
        }
        Ok(())
    }

    fn focus_window(&mut self, target: WindowKey) -> Result<()> {
        self.history.expect_focus(target);
        self.focus_deadline = Some((
            Instant::now() + Duration::from_secs(2),
            self.ui.generation(),
        ));
        if let Err(error) = self.tracker.focus(target) {
            self.history.cancel_focus();
            self.focus_deadline = None;
            return Err(error);
        }
        Ok(())
    }

    fn check_closed_window(&mut self) -> Result<()> {
        let Some(pending) = self.pending_close.as_mut() else {
            return Ok(());
        };
        let now = Instant::now();
        if now >= pending.deadline {
            #[cfg(debug_assertions)]
            eprintln!(
                "tiny-switcher: Cmd-W closure was not confirmed for {:?}",
                pending.window.key
            );
            self.pending_close = None;
            return Ok(());
        }
        if now < pending.next_check {
            return Ok(());
        }
        pending.next_check = now + Duration::from_millis(100);
        let pid = pending.window.key.pid;
        if native::frontmost()? != Some(pid) {
            self.pending_close = None;
            return Ok(());
        }
        if !pending.awaiting_inventory {
            if pending.window.is_live()? {
                return Ok(());
            }
            pending.awaiting_inventory = true;
            self.tracker.refresh(pid)?;
            self.synchronize()?;
            // Let bounded reconciliation retire stale handles before deciding.
            return Ok(());
        }
        if self.tracker.is_reconciling() {
            return Ok(());
        }
        let deadline = pending.deadline;
        self.pending_close = None;
        self.tracker.refresh(pid)?;
        self.synchronize()?;
        if Instant::now() >= deadline || native::frontmost()? != Some(pid) {
            return Ok(());
        }
        if let Some(target) = self
            .history
            .next_window_after_close(pid, self.entries(Mode::AllWindows, None))
        {
            // A close request alone is not evidence of a close, nor of new focus.
            eprintln!(
                "tiny-switcher: last window of PID {pid} closed after Cmd-W; focusing {target:?}"
            );
            self.focus_window(target)?;
        }
        Ok(())
    }

    fn check_focus_transition(&mut self) -> Result<()> {
        let Some(target) = self.history.pending_focus() else {
            self.focus_deadline = None;
            return Ok(());
        };
        let Some((_, generation)) = self
            .focus_deadline
            .filter(|(due, _)| Instant::now() >= *due)
        else {
            return Ok(());
        };
        self.focus_deadline = None;
        let observed = (|| -> Result<_> {
            let front = native::frontmost()?;
            let focused = front.map(native::focused).transpose()?.flatten();
            Ok((front, focused))
        })();
        let message = match observed {
            Ok((front, focused)) => {
                if self.history.settle_focus(front.map(|pid| (pid, focused))) {
                    return Ok(());
                }
                format!(
                    "Window switch to PID {} window {} was not confirmed (observed PID {front:?}, window {focused:?})",
                    target.pid, target.id
                )
            }
            Err(error) => {
                self.history.cancel_focus();
                format!("Cannot verify selected window focus: {error:#}")
            }
        };
        self.report_activation_error(generation, &message)
    }

    fn report_activation_error(&mut self, generation: u64, message: &str) -> Result<()> {
        eprintln!("tiny-switcher: {message}");
        if generation != self.ui.generation() || self.session.is_some() {
            self.ui.notice(message)
        } else {
            self.ui.error(message)
        }
    }
}

pub fn run() -> Result<()> {
    let _lock = state_lock("instance.lock")
        .context("tiny-switcher is already running or its instance lock is unavailable")?;
    install_signal_handlers()?;
    let (sender, receiver) = sync_channel(1024);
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
        discovery_pending: false,
        discovery_restart: false,
        discovery_retry_at: None,
        awaiting_workspace_activation: false,
        focus_deadline: None,
        pending_close: None,
        overlay_refresh: Instant::now(),
        favicons: favicons::Worker::start(sender.clone())?,
        favicon_request: None,
        favicon_access_pending: false,
        favicon_retry_at: Instant::now(),
        favicon_reload_at: None,
    };
    if !native::Permissions::read().accessibility {
        native::Permission::Accessibility.request();
    }
    let mut last_permissions = None;
    let mut retry_tap_at = Instant::now();
    let tap = loop {
        workspace.pump_events(Duration::from_millis(100))?;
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
            retry_tap_at = Instant::now() + Duration::from_secs(2);
        }
        if changed || attempt_tap {
            app.ui.permissions(permissions, permissions.accessibility)?;
            app.ui.error(permissions.missing_message(permissions.accessibility).unwrap_or(
                "Cannot create the hotkey event tap despite reported permissions. Restart tiny-switcher; if this persists, choose \"Allow control of this Mac...\" in its menu bar menu.",
            ))?;
            last_permissions = Some(permissions);
        }
        for event in receiver.try_iter().take(256) {
            match event {
                Event::UiClosed => return Ok(()),
                Event::RequestPermission(permission) => permission.request(),
                Event::RequestFaviconAccess => {
                    app.favicon_access_pending = true;
                    app.request_favicons()?;
                }
                Event::Favicons(loaded) if loaded.request.generation == 0 => {
                    app.ui.favicon_access(loaded.cache_available)?;
                }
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
                workspace.pump_events(Duration::from_millis(20))?;
                hotkeys.poll(app.session.is_some())?;
                if STOP.load(Ordering::Relaxed) {
                    return Ok(());
                }
                let mut refresh = HashSet::new();
                let mut resume_workspace = false;
                for event in receiver.try_iter().take(256) {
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
                            refresh.insert(pid);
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
                                .is_some_and(|pending| pending.window.key.pid != pid)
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
                            refresh.insert(pid);
                        }
                        Event::WorkspaceSuspended => {
                            hotkeys.cancel();
                            resume_workspace = false;
                            app.suspend_workspace()?;
                        }
                        Event::WorkspaceResumed => resume_workspace = true,
                        Event::UserInteraction => {
                            app.pending_close = None;
                            app.history.cancel_focus();
                            app.focus_deadline = None;
                        }
                        Event::Refresh(pid) => {
                            refresh.insert(pid);
                        }
                        Event::ApplicationsChanged => {
                            if !resume_workspace {
                                app.synchronize()?;
                            }
                        }
                        Event::Terminated(pid) => {
                            app.history.forget(pid);
                            app.tracker.apps.remove(&pid);
                        }
                        Event::UiClosed => {
                            STOP.store(true, Ordering::Relaxed);
                        }
                        Event::RequestPermission(permission) => permission.request(),
                        Event::Discovered(windows) => app.discovered(windows),
                        Event::DiscoveryFinished { more } => app.discovery_finished(more),
                        Event::ReopenFinished(generation, error) => {
                            if let Some(message) = error {
                                app.report_activation_error(generation, &message)?;
                            }
                        }
                        Event::Favicons(loaded) => {
                            if loaded.request.generation == 0 {
                                app.favicon_request = None;
                                app.ui.favicon_access(loaded.cache_available)?;
                                continue;
                            }
                            if app.ui.accepts(loaded.request.generation)
                                && app.favicon_request.as_ref() == Some(&loaded.request)
                            {
                                app.ui.favicons(loaded.request.generation, loaded.icons)?;
                                app.favicon_reload_at = loaded
                                    .retry
                                    .then(|| Instant::now() + Duration::from_millis(500));
                            }
                        }
                        Event::RequestFaviconAccess => app.favicon_access_pending = true,
                        Event::RetryFavicons(generation) => {
                            app.retry_favicons(generation, Instant::now());
                        }
                    }
                    if !STOP.load(Ordering::Relaxed) {
                        app.drain_actions()?;
                    }
                }
                if app.check_layout_timeout(Instant::now())? {
                    hotkeys.cancel();
                }
                if resume_workspace && !app.awaiting_workspace_activation {
                    app.resume_workspace()?;
                    reconciliation = Instant::now();
                }
                if app
                    .discovery_retry_at
                    .is_some_and(|due| Instant::now() >= due)
                {
                    app.discover()?;
                }
                app.check_focus_transition()?;
                if !app.awaiting_workspace_activation {
                    let was_reconciling = app.tracker.is_reconciling();
                    app.tracker.reconcile();
                    if was_reconciling && !app.tracker.is_reconciling() {
                        reconciliation = Instant::now();
                        app.overlay_refresh = Instant::now() + Duration::from_millis(500);
                        app.discover()?;
                    }
                    for pid in refresh {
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
                app.request_favicons()?;
                // Reconcile application lifecycle only, not a substitute for focus notifications.
                if !app.tracker.is_reconciling()
                    && reconciliation.elapsed() >= Duration::from_secs(2)
                {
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

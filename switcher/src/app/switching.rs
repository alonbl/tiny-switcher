use super::{App, candidates};
use crate::model::SessionGeneration;
use crate::model::{CurrentEntry, CycleDirection};
use crate::{
    input::{self, Action, Input},
    model::{CommitIntent, Direction, LayoutUpdate, Mode, Session, WindowKey},
    native, ui,
};
use anyhow::{Result, bail};
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_DEFERRED_INPUTS: usize = 128;

#[cfg(test)]
#[path = "../../../tests/src/switching.rs"]
mod tests;

struct PendingStartup {
    pid: i32,
    deadline: Instant,
}

enum SessionRefresh<'a> {
    Inactive,
    RevisionUnchanged,
    EntriesUnchanged,
    SnapshotChanged(&'a Session),
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Preparing(PendingStartup),
    Active(Session),
}

pub(super) struct Switching {
    phase: Phase,
    // A dialog may be raised while its parent remains the AX key window.
    // This cursor is only for consecutive gestures, never for focus history.
    pub(super) navigation_pair: Option<[WindowKey; 2]>,
    pub(super) pending_actions: VecDeque<Input>,
    pub(super) overlay_refresh: Instant,
    pub(super) overlay_revision: u64,
}

impl Switching {
    pub(super) fn raised(&mut self, target: WindowKey) {
        if let Some(pair) = &mut self.navigation_pair {
            if target == pair[1] {
                pair.swap(0, 1);
            } else if target != pair[0] {
                self.navigation_pair = None;
            }
        }
    }

    fn navigation_cursor(
        &mut self,
        entries: &mut [crate::model::Entry],
        front: Option<i32>,
        visible: impl FnOnce(WindowKey, WindowKey) -> Result<bool>,
    ) -> Result<Option<u32>> {
        let Some([cursor, sibling]) = self.navigation_pair else {
            return Ok(None);
        };
        if front != Some(cursor.pid) || !visible(cursor, sibling)? {
            self.navigation_pair = None;
            return Ok(None);
        }
        entries.sort_by_key(|entry| {
            [cursor, sibling]
                .iter()
                .position(|key| entry.pid == key.pid && entry.window_id == Some(key.id))
                .unwrap_or(2)
        });
        Ok(Some(cursor.id))
    }

    fn refresh_session(
        &mut self,
        tracker: &native::Tracker,
        history: &crate::model::History,
    ) -> SessionRefresh<'_> {
        let Phase::Active(session) = &mut self.phase else {
            return SessionRefresh::Inactive;
        };
        let revision = tracker.revision();
        if revision == self.overlay_revision {
            return SessionRefresh::RevisionUnchanged;
        }
        let mut entries = candidates::collect(tracker, session.mode, session.scope_pid);
        history.order(&mut entries, None);
        self.overlay_revision = revision;
        if session.refresh(entries) {
            SessionRefresh::SnapshotChanged(session)
        } else {
            SessionRefresh::EntriesUnchanged
        }
    }

    pub(super) fn new() -> Self {
        Self {
            phase: Phase::Idle,
            navigation_pair: None,
            pending_actions: VecDeque::new(),
            overlay_refresh: Instant::now(),
            overlay_revision: 0,
        }
    }

    pub(super) fn active(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    fn startup(&self) -> Option<&PendingStartup> {
        match &self.phase {
            Phase::Preparing(startup) => Some(startup),
            _ => None,
        }
    }

    pub(super) fn awaiting_focus(&self, pid: i32) -> bool {
        self.startup().is_some_and(|startup| startup.pid == pid)
    }

    pub(super) fn session(&self) -> Option<&Session> {
        match &self.phase {
            Phase::Active(session) => Some(session),
            _ => None,
        }
    }

    pub(super) fn session_mut(&mut self) -> Option<&mut Session> {
        match &mut self.phase {
            Phase::Active(session) => Some(session),
            _ => None,
        }
    }

    pub(super) fn set_session(&mut self, session: Option<Session>) {
        self.phase = session.map_or(Phase::Idle, Phase::Active);
    }

    fn take_session(&mut self) -> Option<Session> {
        match std::mem::take(&mut self.phase) {
            Phase::Active(session) => Some(session),
            other => {
                self.phase = other;
                None
            }
        }
    }

    fn wait_for_startup(&mut self, pid: i32, input: Input) {
        self.phase = Phase::Preparing(PendingStartup {
            pid,
            deadline: input.pressed_at + STARTUP_TIMEOUT,
        });
        self.pending_actions.push_front(input);
    }

    fn committing(&self) -> bool {
        self.session().is_some_and(Session::is_committing)
    }

    fn admit(&mut self, input: Input) -> Result<bool> {
        let action = input.action;
        if action == Action::Cancel {
            return Ok(true);
        }
        // Cmd-W already went to the foreground app. Never replay its monitor after a switch.
        if action == Action::CloseRequested {
            return Ok(!self.active());
        }
        let behind_commit = self.committing()
            && (!self.pending_actions.is_empty() || matches!(action, Action::Cycle(..)));
        if self.startup().is_none() && !behind_commit {
            return Ok(self.active() || !matches!(action, Action::Commit | Action::Confirm));
        }
        if self.pending_actions.len() >= MAX_DEFERRED_INPUTS {
            bail!("Input queue full while waiting for the switcher");
        }
        self.pending_actions.push_back(input);
        Ok(false)
    }

    fn next_action(&mut self) -> Option<Input> {
        if self.startup().is_some() || self.committing() {
            return None;
        }
        self.pending_actions.pop_front()
    }

    fn timeout(&self, now: Instant) -> Option<&'static str> {
        match &self.phase {
            Phase::Preparing(startup) if now >= startup.deadline => {
                Some("Initial window discovery timed out; switching cancelled")
            }
            Phase::Active(session) if session.layout_timed_out(now) => {
                Some("Switcher layout did not arrive within two seconds; switching cancelled")
            }
            _ => None,
        }
    }

    fn cancel(&mut self, failed: bool) {
        // A failed commit already retired its session. Keep later gestures queued.
        if failed && !self.active() {
            return;
        }
        // A trailing autorepeat can belong to an earlier physical press.
        if matches!(std::mem::take(&mut self.phase), Phase::Preparing(_))
            && let Some(latest) = self
                .pending_actions
                .iter()
                .map(|input| input.sequence)
                .max()
        {
            input::cancel_through(latest);
        }
        self.pending_actions.clear();
        if failed {
            input::cancel_pending();
        }
    }
}

impl App {
    pub(super) fn observe_navigation_pair(&mut self, pid: i32, focused: Option<u32>) {
        if let Some(target) = self.history.transition.target()
            && target.pid == pid
            && let Some(id) = focused
            && id != target.id
        {
            self.switching.navigation_pair = Some([target, WindowKey { pid, id }]);
        }
    }

    pub(super) fn interrupt_startup(&mut self, active_pid: Option<i32>) -> Result<()> {
        if let Some(startup) = self.switching.startup()
            && active_pid != Some(startup.pid)
        {
            self.cancel_session(None)?;
        }
        Ok(())
    }

    fn cycle(&mut self, mode: Mode, direction: CycleDirection, input: Input) -> Result<()> {
        if let Some(session) = self.switching.session_mut().filter(|s| s.mode == mode) {
            if session.navigate(if direction == CycleDirection::Reverse {
                Direction::Left
            } else {
                Direction::Right
            })? {
                self.ui.select(session)?;
            }
            return Ok(());
        }
        if self.awaiting_workspace_activation {
            // After unlock, loginwindow may remain frontmost until an app activates.
            self.awaiting_workspace_activation = false;
            self.resume_workspace()?;
        }
        let front = if let Some(target) = self.history.transition.target() {
            let current = self.history.current_focus().map(|(pid, _)| pid);
            // The new Space can become visible after the first activation read.
            if current != Some(target.pid) && native::frontmost()? == Some(target.pid) {
                Some(target.pid)
            } else {
                current
            }
        } else {
            native::frontmost()?
        };
        self.cycle_for_frontmost(mode, direction, input, front)
    }

    pub(super) fn cycle_for_frontmost(
        &mut self,
        mode: Mode,
        direction: CycleDirection,
        input: Input,
        front: Option<i32>,
    ) -> Result<()> {
        if self.switching.take_session().is_some() {
            self.ui.start_replacement()?;
        }
        if let Some(pid) = front {
            let pending = self.history.transition.target();
            let current = self.history.current_entry(pid);
            let needs_focus = pending.is_none_or(|key| key.pid == pid)
                && (current.is_none() || pending.is_some_and(|key| current != Some(key.id)))
                && self.tracker.apps.contains_key(&pid);
            if needs_focus
                && self
                    .activation_read
                    .as_ref()
                    .is_none_or(|read| read.pid != pid)
            {
                self.activation_read = Some(native::ActivationRead::new(pid));
            }
            let missing_window = self.focused_window_missing(pid);
            if missing_window {
                self.tracker.ensure_window_enumeration(pid);
            }
            if needs_focus || missing_window || self.tracker.initializing(pid) {
                self.switching.wait_for_startup(pid, input);
                return Ok(());
            }
        }
        self.begin_cycle(mode, direction, input, front)
    }

    fn focused_window_missing(&self, pid: i32) -> bool {
        self.history.current_window(pid).is_some_and(|id| {
            self.tracker
                .apps
                .get(&pid)
                .is_some_and(|app| app.windows.by_key(WindowKey { pid, id }).is_none())
        })
    }

    fn begin_cycle(
        &mut self,
        mode: Mode,
        direction: CycleDirection,
        input: Input,
        front: Option<i32>,
    ) -> Result<()> {
        let current = front.and_then(|pid| self.history.current_entry(pid));
        let mut entries = candidates::collect(&self.tracker, mode, front);
        self.history
            .order(&mut entries, front.map(|pid| (pid, current)));
        let current = self
            .switching
            .navigation_cursor(&mut entries, front, |cursor, sibling| {
                Ok(self.tracker.visible_pair(cursor, sibling)? && native::frontmost()? == front)
            })?
            .or(current);
        let current_present = entries
            .first()
            .is_some_and(|entry| front == Some(entry.pid) && current == entry.window_id);
        self.switching.set_session(Session::new(
            mode,
            entries,
            direction,
            if current_present {
                CurrentEntry::Present
            } else {
                CurrentEntry::Absent
            },
        ));
        self.switching.overlay_revision = self.tracker.revision();
        if let Some(session) = self.switching.session() {
            #[cfg(debug_assertions)]
            eprintln!(
                "tiny-switcher: selected PID {} window {:?}; current PID {front:?} window {current:?}",
                session.entries[session.selected].pid, session.entries[session.selected].window_id
            );
            if self.ui.accepts(self.ui.generation()) {
                self.ui.update_snapshot(session)?;
            } else {
                self.ui.record_shortcut(input.uptime_ns);
                self.ui.begin_session(session, input.pressed_at)?;
            }
        } else {
            self.ui.error(match mode {
                Mode::AllWindows => "No accessible windows or running applications",
                Mode::AppWindows => "No accessible windows in the frontmost application",
            })?;
        }
        Ok(())
    }

    pub(super) fn action(&mut self, action: Action) -> Result<()> {
        self.apply_input(Input::new(action)?)
    }

    pub(super) fn apply_input(&mut self, input: Input) -> Result<()> {
        self.apply_input_at(input, Instant::now())
    }

    pub(super) fn apply_input_at(&mut self, input: Input, now: Instant) -> Result<()> {
        let action = input.action;
        if matches!(action, Action::Cycle(..) | Action::Commit | Action::Confirm)
            && self.check_gesture_timeout(now)?
        {
            return Ok(());
        }
        if !self.switching.admit(input)? {
            return Ok(());
        }
        self.pending_close = None;
        match action {
            Action::CloseRequested => {
                self.watch_close(input.close_pid, input.pressed_at, now, native::frontmost)
            }
            Action::Cycle(mode, direction) => {
                let result = self.cycle(mode, direction, input);
                if self.switching.startup().is_none() {
                    input::acknowledge_cycle(input.sequence);
                }
                result
            }
            Action::Navigate(direction) => {
                if let Some(session) = self.switching.session_mut()
                    && session.navigate(direction)?
                {
                    self.ui.select(session)?;
                }
                Ok(())
            }
            Action::Cancel => self.cancel_session(None),
            Action::Commit | Action::Confirm => {
                if let Some(session) = self.switching.session_mut() {
                    let intent = if action == Action::Confirm {
                        CommitIntent::Confirm
                    } else {
                        CommitIntent::Release
                    };
                    if session.defer_commit(intent) {
                        return Ok(());
                    }
                    // Return confirms the displayed highlight, not a fallback created below.
                    if action == Action::Confirm {
                        session.select(session.selected);
                    }
                }
                // Only repainting is throttled; commit against the latest cached inventory.
                self.switching.refresh_session(&self.tracker, &self.history);
                let session = self.switching.take_session();
                self.ui.hide()?;
                if let Some(session) = session
                    && let Some(selected) = session.commit_target()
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
                            self.focus_window(target, |_| Ok(true))?;
                        }
                        None => {
                            self.switching.navigation_pair = None;
                            self.history.transition.cancel();
                            native::reopen(selected.pid, self.ui.generation())?;
                        }
                    }
                    // Requests do not change MRU. Only observed focus does.
                }
                Ok(())
            }
        }
    }

    pub(super) fn mouse_action(&mut self, action: ui::MouseAction) -> Result<()> {
        if !self.ui.accepts(action.generation) {
            eprintln!("tiny-switcher: ignoring mouse action from a retired overlay");
            return Ok(());
        }
        // An app-only tile may already have been replaced by a window.
        self.refresh_snapshot(Instant::now())?;
        let Some(session) = self.switching.session_mut() else {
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
                session.select(index);
                self.switching
                    .pending_actions
                    .retain(|input| input.sequence > action.sequence);
                self.action(Action::Confirm)
            }
            ui::MouseCommand::Close => {
                match action.window_id {
                    Some(id) => self.tracker.close(WindowKey {
                        pid: action.pid,
                        id,
                    }),
                    None if self.tracker.app_windows_closed(action.pid) => native::quit(action.pid),
                    None => return Ok(()),
                }?;
                let now = Instant::now();
                session.watch_close(index, now);
                self.switching.overlay_refresh = now;
                Ok(())
            }
        }
    }

    pub(super) fn layout(
        &mut self,
        generation: SessionGeneration,
        columns: NonZeroUsize,
        now: Instant,
    ) -> Result<()> {
        if self.ui.accepts(generation)
            && !self.check_gesture_timeout(now)?
            && let Some(session) = self.switching.session_mut()
        {
            match session.set_columns(columns) {
                LayoutUpdate::Commit(CommitIntent::Release) => return self.action(Action::Commit),
                LayoutUpdate::Commit(CommitIntent::Confirm) => return self.action(Action::Confirm),
                LayoutUpdate::SelectionChanged => self.ui.select(session)?,
                LayoutUpdate::Unchanged => {}
            }
        }
        Ok(())
    }

    pub(super) fn cancel_session(&mut self, error: Option<&str>) -> Result<()> {
        if let Some(startup) = self.switching.startup() {
            self.tracker.release_priority(startup.pid);
        }
        self.switching.cancel(error.is_some());
        match error {
            Some(message) => self.ui.error(message),
            None => self.ui.hide(),
        }
    }

    pub(super) fn handle_input(&mut self, input: Input) -> Result<()> {
        if let Err(error) = self.apply_input(input) {
            eprintln!("tiny-switcher: {error:#}");
            self.cancel_session(Some(&format!("{error:#}")))?;
        }
        Ok(())
    }

    pub(super) fn drain_actions(&mut self) -> Result<()> {
        while !self.stopping()
            && let Some(input) = self.switching.next_action()
        {
            self.handle_input(input)?;
        }
        Ok(())
    }

    pub(super) fn check_gesture_timeout(&mut self, now: Instant) -> Result<bool> {
        let Some(message) = self.switching.timeout(now) else {
            return Ok(false);
        };
        eprintln!("tiny-switcher: {message}");
        self.cancel_session(Some(message))?;
        Ok(true)
    }

    pub(super) fn prioritize_pending_switch(&mut self) {
        if let Some(startup) = self.switching.startup() {
            let pid = startup.pid;
            if self.tracker.initializing(pid) || self.focused_window_missing(pid) {
                self.tracker.prioritize_enumeration(pid);
            } else {
                self.tracker.release_priority(pid);
            }
        }
    }

    pub(super) fn resume_startup(&mut self, now: Instant) -> Result<()> {
        if let Some(startup) = self.switching.startup()
            && !self.tracker.initializing(startup.pid)
            && !(self.tracker.enumerating(startup.pid) && self.focused_window_missing(startup.pid))
            && self
                .activation_read
                .as_ref()
                .is_none_or(|read| read.pid != startup.pid)
        {
            let pid = startup.pid;
            if self.check_gesture_timeout(now)? {
                return Ok(());
            }
            if !self.tracker.apps.contains_key(&pid)
                || (self.history.transition.target().is_none() && native::frontmost()? != Some(pid))
            {
                return self.cancel_session(None);
            }
            self.tracker.release_priority(pid);
            self.switching.phase = Phase::Idle;
            let Some(input) = self.switching.pending_actions.pop_front() else {
                bail!("Missing initial switching input");
            };
            let Action::Cycle(mode, direction) = input.action else {
                bail!("Expected a cycle at the start of a switching gesture");
            };
            let result = self.begin_cycle(mode, direction, input, Some(pid));
            input::acknowledge_cycle(input.sequence);
            if let Err(error) = result {
                return self.cancel_session(Some(&format!("{error:#}")));
            }
            self.drain_actions()?;
        }
        Ok(())
    }

    pub(super) fn refresh_overlay(&mut self, now: Instant) -> Result<()> {
        if now < self.switching.overlay_refresh {
            return Ok(());
        }
        let Some(session) = self.switching.session_mut() else {
            return Ok(());
        };
        if session.awaiting_close(now) && !self.tracker.is_reconciling() {
            self.switching.overlay_refresh = now + super::OVERLAY_REFRESH;
            self.synchronize()?;
        }
        self.refresh_snapshot(now)
    }

    fn refresh_snapshot(&mut self, now: Instant) -> Result<()> {
        match self.switching.refresh_session(&self.tracker, &self.history) {
            SessionRefresh::Inactive | SessionRefresh::RevisionUnchanged => return Ok(()),
            SessionRefresh::EntriesUnchanged => {}
            SessionRefresh::SnapshotChanged(session) => {
                if let Err(error) = self.ui.update_snapshot(session) {
                    // Subsequent index-only selections require this exact snapshot.
                    return self
                        .cancel_session(Some(&format!("Cannot update switcher: {error:#}")));
                }
                self.browser_icons.changed();
            }
        }
        self.switching.overlay_refresh = now + super::OVERLAY_REFRESH;
        Ok(())
    }
}

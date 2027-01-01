use super::{App, candidates};
use crate::model::SessionGeneration;
use crate::model::{CurrentEntry, CycleDirection};
use crate::{
    input::{self, Action, Input},
    model::{CommitIntent, Direction, LayoutUpdate, Mode, Session, WindowKey},
    native, ui,
};
use anyhow::{Result, bail};
use core_graphics::geometry::CGPoint;
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
const CLICK_TIMEOUT: Duration = Duration::from_millis(80);
const CLICK_SKEW_NS: u64 = 10_000_000;
const CLICK_QUEUE_TIMEOUT: Duration = Duration::from_secs(2);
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

struct Click {
    sequence: crate::model::InputSequence,
    timestamp: u64,
    number: i64,
    received_at: Instant,
    point: Option<CGPoint>,
    layout_checked: bool,
    selection: Option<ui::MouseAction>,
}

struct PanelFrame {
    bounds: [f64; 4],
    presented_ns: u64,
}

pub(super) struct NavigationPair {
    pub(super) cursor: WindowKey,
    pub(super) sibling: WindowKey,
    non_key: WindowKey,
}

pub(super) struct Switching {
    phase: Phase,
    replacement_closes: crate::model::CloseRequests,
    clicks: VecDeque<Click>,
    panel_frames: VecDeque<PanelFrame>,
    click_queue_deadline: Option<Instant>,
    retired_click: Option<(u64, i64)>,
    // A dialog may be raised while its parent remains the AX key window.
    // This cursor is only for consecutive gestures, never for focus history.
    pub(super) navigation_pair: Option<NavigationPair>,
    pub(super) pending_actions: VecDeque<Input>,
    pub(super) overlay_refresh: Instant,
    pub(super) overlay_revision: u64,
}

impl Switching {
    pub(super) fn raised(&mut self, target: WindowKey) {
        if let Some(pair) = &mut self.navigation_pair {
            if target == pair.sibling {
                std::mem::swap(&mut pair.cursor, &mut pair.sibling);
            } else if target != pair.cursor {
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
        let Some(NavigationPair {
            cursor, sibling, ..
        }) = self.navigation_pair
        else {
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
            replacement_closes: Default::default(),
            clicks: VecDeque::new(),
            panel_frames: VecDeque::new(),
            click_queue_deadline: None,
            retired_click: None,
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

    pub(super) fn set_session(&mut self, mut session: Option<Session>) {
        self.panel_frames.clear();
        let closes = std::mem::take(&mut self.replacement_closes);
        if let Some(session) = &mut session {
            session.inherit_closes(closes);
        }
        self.phase = session.map_or(Phase::Idle, Phase::Active);
    }

    fn take_session(&mut self) -> Option<Session> {
        self.clicks.clear();
        self.retired_click = None;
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

    fn confirmation_pending(&self) -> bool {
        if self.committing() {
            return self.session().is_some_and(Session::awaiting_confirmation);
        }
        self.pending_actions
            .iter()
            .find(|input| matches!(input.action, Action::Confirm | Action::Commit))
            .is_some_and(|input| input.action == Action::Confirm)
    }

    pub(super) fn set_panel_frame(&mut self, bounds: [f64; 4], presented_ns: u64) {
        if self
            .panel_frames
            .back()
            .is_some_and(|last| last.presented_ns >= presented_ns)
        {
            return;
        }
        if self.panel_frames.len() == MAX_DEFERRED_INPUTS {
            self.panel_frames.pop_front();
        }
        self.panel_frames.push_back(PanelFrame {
            bounds,
            presented_ns,
        });
    }

    fn needs_reply(&self, click: &Click) -> bool {
        if click.selection.is_some() {
            return true;
        }
        let Some(point) = click.point else {
            return false;
        };
        if !click.layout_checked {
            return true;
        }
        // Layout and input arrive independently, including when the panel moves.
        let Some(frame) = self
            .panel_frames
            .iter()
            .rev()
            .find(|f| f.presented_ns <= click.timestamp)
        else {
            return self.panel_frames.is_empty();
        };
        let [x, y, right, top] = frame.bounds;
        (x..right).contains(&point.x) && (y..top).contains(&point.y)
    }

    pub(super) fn layout_checked(&mut self, timestamp: u64) {
        if let Some(click) = self
            .clicks
            .iter_mut()
            .find(|click| click.timestamp == timestamp)
        {
            click.layout_checked = true;
        }
    }

    pub(super) fn pointer_down(
        &mut self,
        sequence: crate::model::InputSequence,
        timestamp: u64,
        number: i64,
        now: Instant,
        point: Option<CGPoint>,
    ) -> Result<()> {
        if self.session().is_some() {
            if self.clicks.is_empty() && !self.pending_actions.is_empty() {
                self.click_queue_deadline = Some(now + CLICK_QUEUE_TIMEOUT);
            }
            self.expire_click(now);
            if self.clicks.len() >= MAX_DEFERRED_INPUTS {
                bail!("Mouse queue full while waiting for the switcher");
            }
            self.clicks.push_back(Click {
                sequence,
                timestamp,
                number,
                received_at: now,
                point,
                layout_checked: false,
                selection: None,
            });
        }
        Ok(())
    }

    pub(super) fn expire_click(&mut self, now: Instant) -> bool {
        if self.clicks.is_empty() {
            return false;
        }
        // Outside clicks have no UI reply. Only use the short wait to unblock keys.
        let waiting = !self.pending_actions.is_empty();
        let timeout = if waiting {
            CLICK_TIMEOUT
        } else {
            CLICK_QUEUE_TIMEOUT
        };
        while self
            .clicks
            .front()
            .is_some_and(|click| !self.needs_reply(click) && now >= click.received_at + timeout)
        {
            self.retired_click = self
                .clicks
                .pop_front()
                .map(|click| (click.timestamp, click.number));
        }
        waiting && self.clicks.is_empty()
    }

    fn click_index(&self, timestamp: u64, number: i64) -> Option<usize> {
        // WindowServer can retime a press between the HID tap and AppKit.
        if number != 0
            && let Some(index) = self.clicks.iter().position(|click| click.number == number)
        {
            return Some(index);
        }
        let (index, click) = self
            .clicks
            .iter()
            .enumerate()
            .min_by_key(|(_, click)| click.timestamp.abs_diff(timestamp))?;
        let delta = click.timestamp.abs_diff(timestamp);
        // Unnumbered presses must be close in time and nearer than any retired press.
        if (number != 0 && click.number != 0)
            || delta > CLICK_SKEW_NS
            || self.retired_click.is_some_and(|(old, retired)| {
                (number != 0 && number == retired) || timestamp <= old || timestamp - old <= delta
            })
        {
            return None;
        }
        Some(index)
    }

    pub(super) fn mouse_dispatched(&mut self, timestamp: u64, number: i64) {
        if let Some(index) = self.click_index(timestamp, number) {
            if let Some(pending) = self
                .clicks
                .iter()
                .take(index + 1)
                .rposition(|click| click.selection.is_some())
            {
                // Acknowledged background clicks must not block input if the
                // preceding tile disappears before mouse-up.
                self.clicks.drain(pending + 1..index + 1);
                return;
            }
            self.retired_click = self
                .clicks
                .drain(..=index)
                .next_back()
                .map(|click| (click.timestamp, click.number));
        }
    }

    pub(super) fn wait_for_mouse_up(
        &mut self,
        action: ui::MouseAction,
        button_down: impl FnOnce() -> bool,
    ) -> Option<ui::MouseAction> {
        // Keep later actions in press order until the first valid selection
        // commits and retires the session.
        let pending = self.clicks.iter().any(|click| click.selection.is_some());
        if let Some(timestamp) = action.mouse_down_ns
            && let Some(index) = self.click_index(timestamp, action.event_number)
            && (pending || (action.command == ui::MouseCommand::Select && button_down()))
        {
            self.clicks[index].selection.get_or_insert(action);
            return None;
        }
        (!pending).then_some(action)
    }

    pub(super) fn released_selection(
        &mut self,
        button_down: impl FnOnce() -> bool,
    ) -> Option<ui::MouseAction> {
        let click = self
            .clicks
            .iter_mut()
            .find(|click| click.selection.is_some())?;
        click.selection.take_if(|_| !button_down())
    }

    fn match_click(&mut self, action: &ui::MouseAction) -> Option<crate::model::InputSequence> {
        let Some(timestamp) = action.mouse_down_ns else {
            return Some(action.sequence);
        };
        if self.clicks.is_empty() {
            if self.retired_click.is_some_and(|(old, retired)| {
                timestamp <= old
                    || (action.event_number != 0 && action.event_number == retired)
                    || ((retired == 0 || action.event_number == 0)
                        && timestamp - old <= CLICK_SKEW_NS)
            }) {
                return None;
            }
            self.retired_click = Some((timestamp, action.event_number));
            return Some(action.sequence);
        }
        let index = self.click_index(timestamp, action.event_number)?;
        // UI responses are ordered; preceding unmatched clicks were outside the tiles.
        let click = self.clicks.drain(..=index).next_back()?;
        self.retired_click = Some((click.timestamp, click.number));
        Some(click.sequence)
    }

    fn admit(&mut self, input: Input, now: Instant) -> Result<bool> {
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
        if self.startup().is_none() && !behind_commit && self.clicks.is_empty() {
            return Ok(self.active() || !matches!(action, Action::Commit | Action::Confirm));
        }
        if self.pending_actions.len() >= MAX_DEFERRED_INPUTS {
            bail!("Input queue full while waiting for the switcher");
        }
        if self.pending_actions.is_empty() && !self.clicks.is_empty() {
            self.click_queue_deadline = Some(now + CLICK_QUEUE_TIMEOUT);
        }
        self.pending_actions.push_back(input);
        Ok(false)
    }

    fn next_action(&mut self) -> Option<Input> {
        if self.startup().is_some() || self.committing() || !self.clicks.is_empty() {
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
            // The tile action has arrived. Only physical mouse-up is outstanding.
            Phase::Active(_) if self.clicks.iter().any(|click| click.selection.is_some()) => None,
            Phase::Active(_)
                if self.clicks.front().is_some_and(|click| {
                    self.needs_reply(click) && now >= click.received_at + CLICK_QUEUE_TIMEOUT
                }) =>
            {
                Some("Overlay click was not acknowledged; switching cancelled")
            }
            Phase::Active(_)
                if !self.clicks.is_empty()
                    && !self.pending_actions.is_empty()
                    && self
                        .click_queue_deadline
                        .is_some_and(|deadline| now >= deadline) =>
            {
                Some("Mouse input delayed switching for two seconds; switching cancelled")
            }
            _ => None,
        }
    }

    fn cancel(&mut self, failed: bool) {
        self.replacement_closes.clear();
        self.clicks.clear();
        self.retired_click = None;
        // A failed commit already retired its session. Keep later gestures queued.
        if failed && !self.active() {
            return;
        }
        self.phase = Phase::Idle;
        // Discarded cycles will never acknowledge preparation to the tap.
        // A trailing autorepeat can belong to an earlier physical press.
        if let Some(latest) = self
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
    pub(super) fn confirm_key_window(&mut self, pid: i32, focused: Option<u32>) {
        // Returning to the key parent preserves the round trip; a dialog that
        // actually takes keyboard focus no longer needs a navigation override.
        self.switching
            .navigation_pair
            .take_if(|pair| pair.non_key.pid == pid && focused == Some(pair.non_key.id));
    }

    pub(super) fn observe_navigation_pair(&mut self, pid: i32, focused: Option<u32>) {
        self.confirm_key_window(pid, focused);
        if let Some(target) = self.history.transition.target()
            && target.pid == pid
            && let Some(id) = focused
            && id != target.id
        {
            self.switching.navigation_pair = Some(NavigationPair {
                cursor: target,
                sibling: WindowKey { pid, id },
                non_key: target,
            });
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
        if let Some(previous) = self.switching.session_mut() {
            let replacement = match mode {
                Mode::AppWindows => {
                    let Some(session) = previous.highlighted_app(direction) else {
                        return Ok(());
                    };
                    Some(session)
                }
                Mode::AllWindows => previous.resume_all_windows(direction, || {
                    let mut entries = candidates::collect(&self.tracker, mode, None);
                    self.history.order(&mut entries, None);
                    entries
                }),
            };
            if let Some(session) = replacement {
                if session.entries.is_empty() {
                    return self.cancel_session(None);
                }
                self.start_replacement()?;
                self.ui.update_snapshot(&session)?;
                self.switching.set_session(Some(session));
                return Ok(());
            }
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

    fn start_replacement(&mut self) -> Result<()> {
        if let Some(previous) = self.switching.take_session() {
            self.switching.replacement_closes = previous.close_requests;
            self.ui.start_replacement()?;
        }
        Ok(())
    }

    pub(super) fn cycle_for_frontmost(
        &mut self,
        mode: Mode,
        direction: CycleDirection,
        input: Input,
        front: Option<i32>,
    ) -> Result<()> {
        self.start_replacement()?;
        if let Some(pid) = front {
            let pending = self.history.transition.target();
            // Only observed focus can skip the read. Visibility may have changed
            // without an AX notification since the last app-only observation.
            let current = self.history.current_window(pid);
            let needs_focus = pending.is_none_or(|key| key.pid == pid)
                && (current.is_none() || pending.is_some_and(|key| current != Some(key.id)))
                && self.tracker.apps.contains_key(&pid);
            if needs_focus {
                self.history.clear_representative(pid);
                if self
                    .activation_read
                    .as_ref()
                    .is_none_or(|read| read.pid != pid)
                {
                    self.activation_read = Some(native::ActivationRead::new(pid));
                }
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
        if !self.switching.admit(input, now)? {
            return Ok(());
        }
        self.pending_close = None;
        match action {
            Action::CloseRequested => {
                self.watch_close(input.close_pid, input.pressed_at, now, native::frontmost)
            }
            Action::CloseSelected => self.close_selected(input.uptime_ns, now),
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
            Action::Commit => self.request_commit(CommitIntent::Release, now),
            Action::Confirm => {
                if !self.ui.can_confirm(input.uptime_ns) {
                    self.switching.take_session();
                    return self.ui.hide();
                }
                self.request_commit(CommitIntent::Confirm, now)
            }
        }
    }

    fn request_commit(&mut self, intent: CommitIntent, now: Instant) -> Result<()> {
        let mut confirmed = None;
        if let Some(session) = self.switching.session_mut() {
            if session.defer_commit(intent) {
                return Ok(());
            }
            // Return confirms the displayed highlight, not a fallback created below.
            if intent == CommitIntent::Confirm {
                session.select(session.selected);
                confirmed = session.highlight_identity();
            }
        }
        // Only repainting is throttled; commit against the latest cached inventory.
        if intent == CommitIntent::Release
            && self
                .switching
                .session()
                .is_some_and(Session::has_close_requests)
        {
            self.refresh_snapshot(now)?;
        } else {
            self.switching.refresh_session(&self.tracker, &self.history);
        }
        if intent == CommitIntent::Confirm
            && self
                .switching
                .session()
                .and_then(Session::highlight_identity)
                != confirmed
        {
            self.switching.take_session();
            return self.ui.hide();
        }
        if intent == CommitIntent::Release
            && self
                .switching
                .session_mut()
                .is_some_and(|session| session.defer_release_for_close(now))
        {
            return Ok(());
        }
        self.commit_selection()
    }

    fn commit_selection(&mut self) -> Result<()> {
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

    fn close_selected(&mut self, pressed_ns: u64, now: Instant) -> Result<()> {
        if self.switching.committing()
            || !self.ui.can_confirm(pressed_ns)
            || self
                .switching
                .panel_frames
                .front()
                .is_none_or(|frame| frame.presented_ns > pressed_ns)
        {
            return Ok(());
        }
        let Some(entry) = self
            .switching
            .session()
            .and_then(|session| session.entries.get(session.selected))
        else {
            return Ok(());
        };
        let target = (entry.pid, entry.window_id);
        let command = if entry.window_id.is_none() && !entry.closed {
            ui::MouseCommand::Quit
        } else {
            ui::MouseCommand::Close
        };
        // A refresh must not redirect a close to the next tile or turn it into a quit.
        self.refresh_snapshot(now)?;
        if let Some(session) = self.switching.session()
            && session.highlight_identity() == Some(target)
        {
            self.close_tile(session.selected, command)?;
        }
        Ok(())
    }

    fn close_tile(&mut self, index: usize, command: ui::MouseCommand) -> Result<()> {
        let Some(session) = self.switching.session_mut() else {
            return Ok(());
        };
        let entry = &session.entries[index];
        let pid = entry.pid;
        match (command, entry.window_id) {
            (ui::MouseCommand::Close, Some(id)) => self.tracker.close(WindowKey { pid, id }),
            (ui::MouseCommand::Quit, None) => native::quit(pid),
            (ui::MouseCommand::Close, None)
                if entry.closed && self.tracker.confirm_windowless(pid)? =>
            {
                native::quit(pid)
            }
            _ => return Ok(()),
        }?;
        let now = Instant::now();
        session.watch_close(index, now);
        self.switching.overlay_refresh = now;
        Ok(())
    }

    pub(super) fn mouse_action(&mut self, action: ui::MouseAction) -> Result<()> {
        if !self.ui.accepts(action.generation) {
            eprintln!("tiny-switcher: ignoring mouse action from a retired overlay");
            return Ok(());
        }
        let Some(sequence) = self.switching.match_click(&action) else {
            #[cfg(debug_assertions)]
            eprintln!(
                "tiny-switcher: ignoring unmatched mouse action {action:?}; latest press {:?}, retired {:?}",
                self.switching
                    .clicks
                    .back()
                    .map(|c| (c.timestamp, c.number)),
                self.switching.retired_click
            );
            return Ok(());
        };
        if self.switching.confirmation_pending() {
            // Validate the click without replacing the grid queued Return refers to.
            if self.switching.overlay_revision != self.tracker.revision()
                && !self
                    .tracker
                    .apps
                    .get(&action.pid)
                    .is_some_and(|app| match action.window_id {
                        Some(id) => app
                            .windows
                            .by_key(WindowKey {
                                pid: action.pid,
                                id,
                            })
                            .is_some(),
                        None => app.windows.is_empty(),
                    })
            {
                return Ok(());
            }
        } else {
            self.refresh_snapshot(Instant::now())?;
        }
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
                #[cfg(debug_assertions)]
                eprintln!(
                    "tiny-switcher: clicked PID {} window {:?}",
                    action.pid, action.window_id
                );
                input::cancel_through(sequence);
                session.select(index);
                self.switching.clicks.clear();
                self.switching
                    .pending_actions
                    .retain(|input| input.sequence > sequence);
                self.request_commit(CommitIntent::Confirm, Instant::now())
            }
            ui::MouseCommand::Close | ui::MouseCommand::Quit => {
                self.close_tile(index, action.command)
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
            let previous = session.selected;
            match session.set_columns(columns) {
                LayoutUpdate::Commit(intent) => {
                    self.request_commit(intent, now)?;
                    if let Some(session) = self.switching.session()
                        && session.selected != previous
                    {
                        self.ui.select(session)?;
                    }
                }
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
            if input.action == Action::CloseSelected && self.switching.session().is_some() {
                return self.ui.notice(&format!("{error:#}"));
            }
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
        // Only defer repainting. An executing release must always reconcile,
        // even when a subsequent gesture has already queued Return.
        if now < self.switching.overlay_refresh || self.switching.confirmation_pending() {
            return Ok(());
        }
        self.refresh_snapshot(now)?;
        let Some(session) = self.switching.session_mut() else {
            return Ok(());
        };
        if session.has_close_requests() && !self.tracker.is_reconciling() {
            self.switching.overlay_refresh = now + super::OVERLAY_REFRESH;
            self.synchronize()?;
            self.refresh_snapshot(now)?;
        }
        if !self
            .switching
            .clicks
            .iter()
            .any(|click| self.switching.needs_reply(click))
            && self
                .switching
                .session_mut()
                .is_some_and(Session::release_ready)
        {
            // Complete the original release before admitting any later gesture.
            if let Err(error) = self.commit_selection() {
                self.cancel_session(Some(&format!("{error:#}")))?;
            }
            self.drain_actions()?;
        }
        Ok(())
    }

    fn refresh_snapshot(&mut self, now: Instant) -> Result<()> {
        // Expire requests before choosing a survivor from the new inventory.
        if let Some(session) = self.switching.session_mut() {
            session.awaiting_close(now);
        }
        let previous = self
            .switching
            .session()
            .and_then(Session::highlight_identity);
        let revision = self.tracker.revision();
        match self.switching.refresh_session(&self.tracker, &self.history) {
            SessionRefresh::Inactive | SessionRefresh::RevisionUnchanged => return Ok(()),
            SessionRefresh::EntriesUnchanged => {}
            SessionRefresh::SnapshotChanged(session) => {
                if previous != session.highlight_identity() {
                    self.ui.replace_highlight(revision);
                }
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

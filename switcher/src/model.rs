use std::collections::{HashMap, HashSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct SessionGeneration(NonZeroU64);

impl SessionGeneration {
    pub const INITIAL: Self = Self(NonZeroU64::MIN);

    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }

    #[cfg(test)]
    pub fn fixture(value: u64) -> Self {
        Self(NonZeroU64::new(value).unwrap())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, serde::Deserialize)]
pub struct PageId(NonZeroU64);

impl PageId {
    pub fn new(value: u64) -> Option<Self> {
        NonZeroU64::new(value).map(Self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentRevision(pub u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct InputSequence(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    AllWindows,
    AppWindows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CycleDirection {
    Forward,
    Reverse,
}

impl CycleDirection {
    pub fn from_shift(shift: bool) -> Self {
        if shift { Self::Reverse } else { Self::Forward }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurrentEntry {
    Present,
    Absent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowKey {
    pub pid: i32,
    pub id: u32,
}

const FOCUS_TIMEOUT: Duration = Duration::from_secs(2);
const LAYOUT_TIMEOUT: Duration = Duration::from_secs(2);
const TILE_CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct History {
    clock: u64,
    apps: HashMap<i32, u64>,
    demoted: Vec<i32>,
    loading: HashSet<i32>,
    startup_ranks: HashMap<WindowKey, u64>,
    representatives: HashMap<i32, u32>,
    windows: HashMap<WindowKey, u64>,
    current: Option<(i32, Option<u32>)>,
    pub transition: FocusTransition,
}

#[derive(Default)]
pub struct FocusTransition {
    pending: Option<PendingFocus>,
}

struct PendingFocus {
    target: WindowKey,
    confirmed: bool,
    coverage_at: Option<Instant>,
    deadline: Instant,
    generation: SessionGeneration,
}

impl FocusTransition {
    fn accepts(&mut self, pid: i32, window: Option<u32>) -> bool {
        let Some(pending) = &mut self.pending else {
            return true;
        };
        // Space transitions can briefly activate an unrelated app or sibling window.
        if pending.target.pid != pid || window != Some(pending.target.id) {
            return false;
        }
        pending.confirmed = true;
        true
    }

    pub fn begin(&mut self, target: WindowKey, generation: SessionGeneration, now: Instant) {
        self.pending = Some(PendingFocus {
            target,
            confirmed: false,
            coverage_at: Some(now + Duration::from_millis(150)),
            deadline: now + FOCUS_TIMEOUT,
            generation,
        });
    }

    pub fn take_coverage_check(
        &mut self,
        now: Instant,
    ) -> Option<(WindowKey, SessionGeneration, Instant)> {
        let pending = self.pending.as_mut()?;
        let due = pending.coverage_at.take_if(|at| now >= *at)?;
        let expires = due + Duration::from_millis(350);
        (now < expires).then_some((pending.target, pending.generation, expires))
    }

    pub fn due(&self, now: Instant) -> Option<(WindowKey, SessionGeneration)> {
        self.pending
            .as_ref()
            .filter(|pending| now >= pending.deadline)
            .map(|pending| (pending.target, pending.generation))
    }

    pub fn target(&self) -> Option<WindowKey> {
        self.pending.as_ref().map(|pending| pending.target)
    }

    fn confirmed(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.confirmed)
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    fn retire(&mut self, matches: impl FnOnce(WindowKey) -> bool) -> Option<SessionGeneration> {
        self.pending
            .take_if(|pending| matches(pending.target))
            .map(|pending| pending.generation)
    }
}

impl History {
    pub fn observe(&mut self, pid: i32, window: Option<u32>) -> bool {
        if !self.transition.accepts(pid, window) {
            return false;
        }
        self.record(pid, window)
    }

    fn record(&mut self, pid: i32, window: Option<u32>) -> bool {
        if self.current == Some((pid, window)) {
            return false;
        }
        if self.current == Some((pid, None))
            || (self.current.is_none() && self.apps.get(&pid) == Some(&self.clock))
        {
            // Resolving the same activation does not make its siblings previous targets.
            self.startup_ranks.retain(|_, rank| *rank != self.clock);
        }
        self.representatives.remove(&pid);
        self.loading.remove(&pid);
        self.demoted.retain(|&app| app != pid);
        self.current = Some((pid, window));
        self.clock += 1;
        self.apps.insert(pid, self.clock);
        if let Some(id) = window {
            let key = WindowKey { pid, id };
            self.startup_ranks.remove(&key);
            self.windows.insert(key, self.clock);
        }
        true
    }

    // The sole visible tile can stand for a foreground app in the switcher.
    // This is app recency, not evidence of keyboard focus on that window.
    pub fn observe_representative(&mut self, key: WindowKey) {
        if self.current_window(key.pid).is_some()
            || self.transition.target().is_some_and(|target| target != key)
        {
            return;
        }
        self.record(key.pid, None);
        self.loading.remove(&key.pid);
        self.representatives.insert(key.pid, key.id);
    }

    pub fn clear_representative(&mut self, pid: i32) {
        self.representatives.remove(&pid);
    }

    pub fn observe_loading(&mut self, pid: i32) {
        if self.observe_activation(pid, None) {
            self.loading.insert(pid);
        }
    }

    pub fn reconcile_window_ranks<I: Iterator<Item = WindowKey>>(
        &mut self,
        windows: impl Fn(i32) -> I,
        confirmed_windowless: impl Fn(i32) -> bool,
    ) {
        self.loading.retain(|&pid| !confirmed_windowless(pid));
        self.demoted.retain(|&pid| windows(pid).next().is_none());
        self.representatives
            .retain(|&pid, id| windows(pid).eq([WindowKey { pid, id: *id }]));
        // Later focus promotes only that window; siblings retain the original rank.
        for &pid in &self.loading {
            for key in windows(pid) {
                self.startup_ranks.entry(key).or_insert(self.apps[&pid]);
            }
        }
    }

    pub fn current_entry(&self, pid: i32) -> Option<u32> {
        let (front, focused) = self.current?;
        if front != pid {
            return None;
        }
        focused.or_else(|| self.representatives.get(&pid).copied())
    }

    pub fn observe_activation(&mut self, pid: i32, window: Option<u32>) -> bool {
        // A later app-property read must not replace a window already named by AX.
        if (self.transition.target().is_none() || self.transition.confirmed())
            && self.current_window(pid).is_some()
        {
            return false;
        }
        self.observe(pid, window)
    }

    pub fn invalidate_focus(&mut self, pid: i32) {
        if self.transition.target().is_none() && self.current_window(pid).is_some() {
            self.current = Some((pid, None));
        }
    }

    pub fn current_window(&self, pid: i32) -> Option<u32> {
        self.current
            .filter(|(front, _)| *front == pid)
            .and_then(|(_, id)| id)
    }

    pub fn current_focus(&self) -> Option<(i32, Option<u32>)> {
        self.current
    }

    pub fn settle_focus(&mut self, observed: Option<(i32, Option<u32>)>) -> bool {
        let target = self.transition.target();
        self.transition.cancel();
        if let Some((pid, window)) = observed {
            self.observe(pid, window);
        } else {
            self.current = None;
        }
        target.is_some_and(|target| observed == Some((target.pid, Some(target.id))))
    }

    pub fn forget(&mut self, pid: i32) -> Option<SessionGeneration> {
        self.apps.remove(&pid);
        self.demoted.retain(|&app| app != pid);
        self.loading.remove(&pid);
        self.startup_ranks.retain(|key, _| key.pid != pid);
        self.representatives.remove(&pid);
        self.windows.retain(|key, _| key.pid != pid);
        if self.current.is_some_and(|(front, _)| front == pid) {
            self.current = None;
        }
        self.transition.retire(|target| target.pid == pid)
    }

    pub fn forget_window(&mut self, key: WindowKey) -> Option<SessionGeneration> {
        if !self.demoted.contains(&key.pid) {
            self.demoted.push(key.pid);
        }
        self.startup_ranks.remove(&key);
        if self.representatives.get(&key.pid) == Some(&key.id) {
            self.representatives.remove(&key.pid);
        }
        self.windows.remove(&key);
        if self.current_window(key.pid) == Some(key.id) {
            self.current = Some((key.pid, None));
        }
        self.transition.retire(|target| target == key)
    }

    pub fn prune_windows(&mut self, live: &HashSet<WindowKey>) {
        self.startup_ranks.retain(|key, _| live.contains(key));
        self.representatives
            .retain(|&pid, id| live.contains(&WindowKey { pid, id: *id }));
        self.windows.retain(|key, _| {
            if live.contains(key) {
                return true;
            }
            if !self.demoted.contains(&key.pid) {
                self.demoted.push(key.pid);
            }
            false
        });
        if let Some((pid, Some(id))) = self.current
            && !live.contains(&WindowKey { pid, id })
        {
            self.current = Some((pid, None));
        }
    }

    pub fn window_rank(&self, pid: i32, id: u32) -> u64 {
        self.windows
            .get(&WindowKey { pid, id })
            .copied()
            .unwrap_or(0)
    }

    pub fn order(&self, entries: &mut [Entry], current: Option<(i32, Option<u32>)>) {
        entries.sort_by(|a, b| {
            let rank = |entry: &Entry| {
                let is_current = current
                    .is_some_and(|(pid, window)| entry.pid == pid && entry.window_id == window);
                let recency = match entry.window_id {
                    Some(id) if self.representatives.get(&entry.pid) != Some(&id) => {
                        let key = WindowKey { pid: entry.pid, id };
                        self.startup_ranks
                            .get(&key)
                            .copied()
                            // This activation is not a previous target until focus moves on.
                            .filter(|&rank| {
                                rank != self.clock || self.current != Some((entry.pid, None))
                            })
                            .unwrap_or_else(|| self.window_rank(entry.pid, id))
                    }
                    _ => self.apps.get(&entry.pid).copied().unwrap_or(0),
                };
                let bottom = if entry.window_id.is_none() {
                    self.demoted.iter().position(|&pid| pid == entry.pid)
                } else {
                    None
                };
                (std::cmp::Reverse(bottom), is_current, recency)
            };
            rank(b)
                .cmp(&rank(a))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.pid.cmp(&b.pid))
                .then_with(|| a.window_id.cmp(&b.window_id))
        });
    }

    pub fn next_window_after_close(&self, pid: i32, mut entries: Vec<Entry>) -> Option<WindowKey> {
        if !entries
            .iter()
            .any(|entry| entry.pid == pid && entry.window_id.is_none())
        {
            return None;
        }
        entries.retain(|entry| entry.pid != pid && entry.window_id.is_some());
        self.order(&mut entries, None);
        entries
            .first()
            .and_then(|entry| entry.window_id.map(|id| WindowKey { pid: entry.pid, id }))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub pid: i32,
    pub window_id: Option<u32>,
    pub title: String,
    pub app_name: String,
    pub minimized: bool,
    pub closed: bool,
    pub fullscreen: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitIntent {
    Release,
    Confirm,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LayoutUpdate {
    Unchanged,
    SelectionChanged,
    Commit(CommitIntent),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseState {
    Pending(Instant),
    Expired,
}

pub(crate) type CloseRequests = HashMap<(i32, Option<u32>), CloseState>;

#[derive(PartialEq, Eq)]
enum Selection {
    Committable,
    CloseTimedOut,
    NoSurvivor,
}

pub struct Session {
    pub mode: Mode,
    pub entries: Vec<Entry>,
    pub selected: usize,
    selection: Selection,
    pub(crate) close_requests: CloseRequests,
    release_deadline: Option<Instant>,
    pub scope_pid: Option<i32>,
    saved_all_windows: Option<(Vec<Entry>, usize)>,
    commit_pending: Option<CommitIntent>,
    layout_deadline: Option<Instant>,
    columns: Option<NonZeroUsize>,
    pending_navigation: Vec<Direction>,
}

impl Session {
    pub fn new(
        mode: Mode,
        entries: Vec<Entry>,
        direction: CycleDirection,
        current: CurrentEntry,
    ) -> Option<Self> {
        let mut session = Self::at(mode, entries, 0)?;
        if current == CurrentEntry::Present || direction == CycleDirection::Reverse {
            session.step(direction);
        }
        Some(session)
    }

    fn at(mode: Mode, entries: Vec<Entry>, selected: usize) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        Some(Self {
            mode,
            scope_pid: (mode == Mode::AppWindows).then(|| entries[0].pid),
            saved_all_windows: None,
            entries,
            selected,
            selection: Selection::Committable,
            close_requests: HashMap::new(),
            release_deadline: None,
            commit_pending: None,
            layout_deadline: Some(Instant::now() + LAYOUT_TIMEOUT),
            columns: None,
            pending_navigation: Vec::new(),
        })
    }

    pub fn highlighted_app(&mut self, direction: CycleDirection) -> Option<Self> {
        let (pid, Some(id)) = self.highlight_identity()? else {
            return None;
        };
        let entries: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| entry.pid == pid && entry.window_id.is_some())
            .cloned()
            .collect();
        let selected = entries
            .iter()
            .position(|entry| entry.window_id == Some(id))?;
        let mut session = Self::at(Mode::AppWindows, entries, selected)?;
        session.saved_all_windows = Some((std::mem::take(&mut self.entries), self.selected));
        session.step(direction);
        Some(session)
    }

    pub fn resume_all_windows(
        &mut self,
        direction: CycleDirection,
        inventory: impl FnOnce() -> Vec<Entry>,
    ) -> Option<Self> {
        let (entries, selected) = self.saved_all_windows.take()?;
        let mut session = Self::at(Mode::AllWindows, entries, selected)?;
        session.refresh_entries(inventory(), Some(direction));
        Some(session)
    }

    pub fn step(&mut self, direction: CycleDirection) {
        let count = self.entries.len();
        if count <= 1 {
            return;
        }
        self.selection = Selection::Committable;
        self.selected = if direction == CycleDirection::Reverse {
            (self.selected + count - 1) % count
        } else {
            (self.selected + 1) % count
        };
    }

    pub fn navigate(&mut self, direction: Direction) -> Result<bool> {
        if self.is_committing() {
            return Ok(false);
        }
        if self.pending_navigation.is_empty()
            && matches!(direction, Direction::Left | Direction::Right)
        {
            let previous = self.selected;
            self.step(if direction == Direction::Left {
                CycleDirection::Reverse
            } else {
                CycleDirection::Forward
            });
            return Ok(self.selected != previous);
        }
        let Some(columns) = self.columns else {
            ensure!(
                self.pending_navigation.len() < 128,
                "Navigation queue full while awaiting UI layout"
            );
            self.pending_navigation.push(direction);
            return Ok(false);
        };
        let previous = self.selected;
        self.move_in_grid(direction, columns);
        Ok(self.selected != previous)
    }

    pub fn defer_commit(&mut self, intent: CommitIntent) -> bool {
        if self.columns.is_none() && !self.pending_navigation.is_empty() {
            self.commit_pending.get_or_insert(intent);
            return true;
        }
        false
    }

    pub fn select(&mut self, index: usize) {
        self.release_deadline = None;
        self.selection = Selection::Committable;
        self.selected = index;
        self.pending_navigation.clear();
        self.commit_pending = None;
    }

    pub fn commit_target(&self) -> Option<&Entry> {
        self.entries
            .get(self.selected)
            .filter(|_| self.selection == Selection::Committable)
    }

    pub fn highlight_identity(&self) -> Option<(i32, Option<u32>)> {
        self.entries
            .get(self.selected)
            .map(|entry| (entry.pid, entry.window_id))
    }

    pub fn is_committing(&self) -> bool {
        self.commit_pending.is_some() || self.release_deadline.is_some()
    }

    pub fn awaiting_confirmation(&self) -> bool {
        self.commit_pending == Some(CommitIntent::Confirm)
    }

    pub fn layout_timed_out(&self, now: Instant) -> bool {
        self.layout_deadline.is_some_and(|deadline| now >= deadline)
    }

    pub fn set_columns(&mut self, columns: NonZeroUsize) -> LayoutUpdate {
        self.columns = Some(columns);
        self.layout_deadline = None;
        let previous = self.selected;
        for direction in std::mem::take(&mut self.pending_navigation) {
            self.move_in_grid(direction, columns);
        }
        if let Some(intent) = self.commit_pending.take() {
            LayoutUpdate::Commit(intent)
        } else if self.selected != previous {
            LayoutUpdate::SelectionChanged
        } else {
            LayoutUpdate::Unchanged
        }
    }

    fn move_in_grid(&mut self, direction: Direction, columns: NonZeroUsize) {
        if self.entries.is_empty() {
            return;
        }
        match direction {
            Direction::Left => self.step(CycleDirection::Reverse),
            Direction::Right => self.step(CycleDirection::Forward),
            Direction::Up | Direction::Down => {
                let columns = columns.get();
                let rows = self.entries.len().div_ceil(columns);
                if rows == 1 {
                    return;
                }
                self.selection = Selection::Committable;
                let row = self.selected / columns;
                let column = self.selected % columns;
                let next_row = match direction {
                    Direction::Up => (row + rows - 1) % rows,
                    _ => (row + 1) % rows,
                };
                self.selected = (next_row * columns + column).min(self.entries.len() - 1);
            }
        }
    }

    pub fn watch_close(&mut self, index: usize, now: Instant) {
        if index == self.selected && self.selection == Selection::CloseTimedOut {
            self.selection = Selection::Committable;
        }
        let entry = &self.entries[index];
        self.close_requests.insert(
            (entry.pid, entry.window_id),
            CloseState::Pending(now + TILE_CLOSE_TIMEOUT),
        );
    }

    fn close_states(&self, entry: &Entry) -> impl Iterator<Item = CloseState> + '_ {
        [(entry.pid, entry.window_id), (entry.pid, None)]
            .into_iter()
            .filter_map(|key| self.close_requests.get(&key).copied())
    }

    pub(crate) fn inherit_closes(&mut self, requests: CloseRequests) {
        self.close_requests.extend(requests);
        if self.commit_target().is_some_and(|entry| {
            self.close_states(entry)
                .any(|state| state == CloseState::Expired)
        }) {
            self.selection = Selection::CloseTimedOut;
        }
    }

    fn closing_selection(&self) -> bool {
        self.commit_target().is_some_and(|entry| {
            self.close_states(entry)
                .any(|state| matches!(state, CloseState::Pending(_)))
        })
    }

    pub fn defer_release_for_close(&mut self, now: Instant) -> bool {
        if !self.closing_selection() {
            return false;
        }
        self.release_deadline
            .get_or_insert(now + TILE_CLOSE_TIMEOUT);
        true
    }

    pub fn release_ready(&mut self) -> bool {
        if self.release_deadline.is_some() && !self.closing_selection() {
            self.release_deadline = None;
            return true;
        }
        false
    }

    pub fn has_close_requests(&self) -> bool {
        self.close_requests
            .values()
            .any(|state| matches!(state, CloseState::Pending(_)))
    }

    pub fn awaiting_close(&mut self, now: Instant) -> bool {
        let closing = self.closing_selection();
        for state in self.close_requests.values_mut() {
            if matches!(state, CloseState::Pending(deadline) if now >= *deadline) {
                *state = CloseState::Expired;
            }
        }
        if closing
            && (!self.closing_selection()
                || self
                    .release_deadline
                    .is_some_and(|deadline| now >= deadline))
        {
            self.selection = Selection::CloseTimedOut;
        }
        self.has_close_requests()
    }

    pub fn refresh(&mut self, updates: Vec<Entry>) -> bool {
        self.refresh_entries(updates, None)
    }

    fn refresh_entries(&mut self, updates: Vec<Entry>, resume: Option<CycleDirection>) -> bool {
        self.close_requests.retain(|&(pid, window_id), _| {
            self.scope_pid.is_some_and(|scope| scope != pid)
                || updates.iter().any(|entry| {
                    entry.pid == pid && (window_id.is_none() || entry.window_id == window_id)
                })
        });
        let mut positions: HashMap<_, _> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| ((entry.pid, entry.window_id), index))
            .collect();
        let mut slots: Vec<_> = (0..self.entries.len()).map(|_| None).collect();
        let mut additions = Vec::new();
        let mut app_tiles = Vec::new();
        for update in updates {
            // The first newly resolved window inherits its app-only slot.
            let position = positions
                .remove(&(update.pid, update.window_id))
                .or_else(|| positions.remove(&(update.pid, None)));
            if let Some(index) = position {
                slots[index] = Some(update);
            } else if update.window_id.is_none() {
                app_tiles.push(update);
            } else {
                additions.push(update);
            }
        }
        let old_selected = self.selected;
        let mut selected_slot = old_selected;
        let anchor_present = slots.get(old_selected).is_some_and(Option::is_some);
        if resume.is_none() && self.selection != Selection::NoSurvivor && !anchor_present {
            // Only windows present in both snapshots can inherit a removed selection.
            let survivor = (old_selected..slots.len())
                .chain(0..old_selected)
                .find(|&index| {
                    slots[index].is_some()
                        && self.entries[index].window_id.is_some()
                        && !self
                            .close_states(&self.entries[index])
                            .any(|state| state == CloseState::Expired)
                });
            if let Some(index) = survivor {
                self.selection = Selection::Committable;
                selected_slot = index;
            } else {
                self.selection = Selection::NoSurvivor;
            }
        }
        let mut next = Vec::with_capacity(slots.len() + additions.len());
        for (index, entry) in slots.into_iter().enumerate() {
            if index == selected_slot {
                self.selected = next.len();
            }
            if let Some(entry) = entry {
                next.push(entry);
            }
        }
        next.extend(additions);
        next.extend(app_tiles);
        // A removed anchor leaves the cursor in the gap between its neighbors.
        self.selected = match resume {
            Some(CycleDirection::Forward) if !next.is_empty() => {
                (self.selected + usize::from(anchor_present)) % next.len()
            }
            Some(CycleDirection::Reverse) if !next.is_empty() => {
                (self.selected + next.len() - 1) % next.len()
            }
            _ => self.selected.min(next.len().saturating_sub(1)),
        };
        let changed = next != self.entries || self.selected != old_selected;
        self.entries = next;
        changed
    }
}

#[cfg(test)]
#[path = "../../tests/src/model.rs"]
mod tests;

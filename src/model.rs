use std::collections::HashMap;

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    AllWindows,
    AppWindows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowKey {
    pub pid: i32,
    pub id: u32,
}

#[derive(Default)]
pub struct History {
    clock: u64,
    apps: HashMap<i32, u64>,
    windows: HashMap<WindowKey, u64>,
    current: Option<(i32, Option<u32>)>,
    pending: Option<PendingFocus>,
}

struct PendingFocus {
    target: WindowKey,
    confirmed: bool,
}

impl History {
    pub fn observe(&mut self, pid: i32, window: Option<u32>) -> bool {
        if let Some(pending) = self.pending.as_mut() {
            if pending.target.pid == pid {
                if window != Some(pending.target.id) {
                    return false;
                }
                pending.confirmed = true;
            } else {
                // Space transitions can briefly activate an unrelated app.
                // Explicit user interaction or the focus deadline ends this guard.
                return false;
            }
        }
        if self.current == Some((pid, window)) {
            return false;
        }
        self.current = Some((pid, window));
        self.clock += 1;
        self.apps.insert(pid, self.clock);
        if let Some(id) = window {
            self.windows.insert(WindowKey { pid, id }, self.clock);
        }
        true
    }

    pub fn observe_activation(&mut self, pid: i32, window: Option<u32>) -> bool {
        // A later app-property read must not replace a window already named by AX.
        if (self.pending.is_none() || self.focus_confirmed()) && self.current_window(pid).is_some()
        {
            return false;
        }
        self.observe(pid, window)
    }

    pub fn current_window(&self, pid: i32) -> Option<u32> {
        self.current
            .filter(|(front, _)| *front == pid)
            .and_then(|(_, id)| id)
    }

    pub fn current_focus(&self) -> Option<(i32, Option<u32>)> {
        self.current
    }

    pub fn expect_focus(&mut self, target: WindowKey) {
        self.pending = Some(PendingFocus {
            target,
            confirmed: false,
        });
    }

    pub fn pending_focus(&self) -> Option<WindowKey> {
        self.pending.as_ref().map(|pending| pending.target)
    }

    fn focus_confirmed(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.confirmed)
    }

    pub fn settle_focus(&mut self, observed: Option<(i32, Option<u32>)>) -> bool {
        let pending = self.pending.take();
        if let Some((pid, window)) = observed {
            self.observe(pid, window);
        } else {
            self.current = None;
        }
        pending
            .is_some_and(|pending| observed == Some((pending.target.pid, Some(pending.target.id))))
    }

    pub fn cancel_focus(&mut self) {
        self.pending = None;
    }

    pub fn forget(&mut self, pid: i32) {
        self.apps.remove(&pid);
        self.windows.retain(|key, _| key.pid != pid);
        if self.current.is_some_and(|(front, _)| front == pid) {
            self.current = None;
        }
    }

    pub fn prune_windows(&mut self, pid: i32, live: &[u32]) {
        self.windows
            .retain(|key, _| key.pid != pid || live.contains(&key.id));
        if self
            .current_window(pid)
            .is_some_and(|id| !live.contains(&id))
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
                    Some(id) => self.window_rank(entry.pid, id),
                    None => self.apps.get(&entry.pid).copied().unwrap_or(0),
                };
                (is_current, recency)
            };
            rank(b)
                .cmp(&rank(a))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.pid.cmp(&b.pid))
                .then_with(|| a.window_id.cmp(&b.window_id))
        });
    }

    pub fn next_window_after_close(&self, pid: i32, mut entries: Vec<Entry>) -> Option<WindowKey> {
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

pub struct Session {
    pub mode: Mode,
    pub entries: Vec<Entry>,
    pub selected: usize,
    pub sticky: bool,
    pub scope_pid: Option<i32>,
}

impl Session {
    pub fn new(
        mode: Mode,
        entries: Vec<Entry>,
        reverse: bool,
        current_present: bool,
    ) -> Option<Self> {
        if entries.is_empty() {
            return None;
        }
        let mut session = Self {
            mode,
            scope_pid: (mode == Mode::AppWindows).then(|| entries[0].pid),
            entries,
            selected: 0,
            sticky: false,
        };
        if current_present || reverse {
            session.step(reverse);
        }
        Some(session)
    }

    pub fn step(&mut self, reverse: bool) {
        let count = self.entries.len();
        if count == 0 {
            return;
        }
        self.selected = if reverse {
            (self.selected + count - 1) % count
        } else {
            (self.selected + 1) % count
        };
    }

    pub fn refresh(&mut self, mut updates: Vec<Entry>) -> bool {
        let old = self.entries.clone();
        let old_selected = self.selected;
        let mut target = old
            .get(old_selected)
            .map(|entry| (entry.pid, entry.window_id));
        self.entries.clear();
        for entry in &old {
            if let Some(index) = updates
                .iter()
                .position(|update| (update.pid, update.window_id) == (entry.pid, entry.window_id))
                .or_else(|| {
                    if entry.window_id.is_none() {
                        updates.iter().position(|update| update.pid == entry.pid)
                    } else {
                        None
                    }
                })
            {
                let update = updates.remove(index);
                if target == Some((entry.pid, entry.window_id)) {
                    target = Some((update.pid, update.window_id));
                }
                self.entries.push(update);
            }
        }
        self.entries.extend(updates);
        self.selected = self
            .entries
            .iter()
            .position(|entry| Some((entry.pid, entry.window_id)) == target)
            .unwrap_or(old_selected.min(self.entries.len().saturating_sub(1)));
        self.entries != old || self.selected != old_selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: i32, id: u32) -> Entry {
        Entry {
            pid,
            window_id: Some(id),
            title: format!("{pid}-{id}"),
            app_name: String::new(),
            minimized: false,
            closed: false,
            fullscreen: None,
        }
    }

    #[test]
    fn close_handoff_uses_window_lru_without_reopening_windowless_apps() {
        let mut history = History::default();
        history.observe(3, Some(30));
        history.observe(2, Some(20));
        history.observe(4, None);
        history.observe(1, Some(10));
        let mut windowless = entry(4, 40);
        windowless.window_id = None;
        let mut minimized = entry(2, 20);
        minimized.minimized = true;
        assert_eq!(
            history.next_window_after_close(
                1,
                vec![entry(1, 10), entry(3, 30), windowless.clone(), minimized],
            ),
            Some(WindowKey { pid: 2, id: 20 }),
        );
        assert_eq!(
            history.next_window_after_close(1, vec![entry(1, 10), windowless]),
            None,
        );
    }

    #[test]
    fn external_focus_beats_unseen_apps_and_window_order() {
        let mut history = History::default();
        history.observe(2, Some(20));
        history.observe(1, Some(10));
        history.observe(3, Some(30));
        let mut entries = vec![entry(0, 1), entry(1, 10), entry(2, 20), entry(3, 30)];
        history.order(&mut entries, Some((3, Some(30))));
        assert_eq!(
            entries.iter().map(|e| e.pid).collect::<Vec<_>>(),
            [3, 1, 2, 0]
        );
        let session = Session::new(Mode::AllWindows, entries, false, true).unwrap();
        assert_eq!(session.entries[session.selected].pid, 1);
    }

    #[test]
    fn closing_tiles_preserves_order_selection_and_an_empty_pinned_session() {
        let mut session = Session::new(
            Mode::AllWindows,
            vec![entry(1, 10), entry(2, 20), entry(3, 30)],
            false,
            true,
        )
        .unwrap();
        session.sticky = true;
        assert!(!session.refresh(vec![entry(3, 30), entry(2, 20), entry(1, 10)]));
        assert!(session.refresh(vec![entry(3, 30), entry(2, 20)]));
        assert_eq!(session.entries[session.selected].window_id, Some(20));
        assert!(session.refresh(vec![entry(4, 40), entry(3, 30)]));
        assert_eq!(session.entries[session.selected].window_id, Some(30));
        assert_eq!(session.entries[1].window_id, Some(40));
        assert!(session.refresh(vec![]));
        session.step(false);
        session.step(true);
        assert_eq!(session.selected, 0);
        assert!(session.entries.is_empty() && session.sticky);
    }

    #[test]
    fn discovery_replaces_the_selected_app_placeholder_without_switching_to_another_app() {
        let mut placeholder = entry(2, 20);
        placeholder.window_id = None;
        let mut session = Session::new(
            Mode::AllWindows,
            vec![entry(1, 10), placeholder, entry(3, 30)],
            false,
            true,
        )
        .unwrap();
        assert!(!session.sticky);
        assert!(session.refresh(vec![entry(2, 21), entry(3, 30), entry(2, 20), entry(1, 10)]));
        assert_eq!(session.entries[session.selected], entry(2, 21));
        assert_eq!(
            session.entries,
            [entry(1, 10), entry(2, 21), entry(3, 30), entry(2, 20)]
        );
        session.step(false);
        assert!(session.refresh(vec![
            entry(2, 22),
            entry(2, 20),
            entry(1, 10),
            entry(2, 21),
            entry(3, 30)
        ]));
        assert_eq!(session.entries[session.selected], entry(3, 30));
        assert_eq!(
            session.entries,
            [
                entry(1, 10),
                entry(2, 21),
                entry(3, 30),
                entry(2, 20),
                entry(2, 22)
            ]
        );
        session.step(false);
        assert_eq!(session.entries[session.selected], entry(2, 20));
    }

    #[test]
    fn windows_have_independent_recency_and_frozen_session_order() {
        let mut history = History::default();
        history.observe(1, Some(10));
        history.observe(1, Some(11));
        history.observe(1, Some(12));
        let mut entries = vec![entry(1, 10), entry(1, 12), entry(1, 11)];
        history.order(&mut entries, Some((1, Some(12))));
        let mut session = Session::new(Mode::AppWindows, entries, false, true).unwrap();
        history.observe(1, Some(10));
        assert_eq!(session.entries[session.selected].window_id, Some(11));
        session.step(false);
        assert_eq!(session.entries[session.selected].window_id, Some(10));
        session.step(false);
        assert_eq!(session.entries[session.selected].window_id, Some(12));
        session.step(true);
        assert_eq!(session.entries[session.selected].window_id, Some(10));
    }

    #[test]
    fn empty_single_reverse_and_pid_reuse() {
        assert!(Session::new(Mode::AllWindows, vec![], false, false).is_none());
        assert_eq!(
            Session::new(Mode::AllWindows, vec![entry(1, 1)], true, true)
                .unwrap()
                .selected,
            0
        );
        assert_eq!(
            Session::new(
                Mode::AllWindows,
                vec![entry(1, 1), entry(2, 2), entry(3, 3)],
                true,
                true
            )
            .unwrap()
            .selected,
            2
        );
        let mut history = History::default();
        history.observe(1, Some(1));
        history.forget(1);
        assert_eq!(history.window_rank(1, 1), 0);
    }

    #[test]
    fn missing_current_target_does_not_skip_most_recent() {
        let session = Session::new(
            Mode::AllWindows,
            vec![entry(2, 2), entry(3, 3)],
            false,
            false,
        )
        .unwrap();
        assert_eq!(session.selected, 0);
    }

    #[test]
    fn global_switching_interleaves_windows_of_the_same_app_by_focus() {
        let mut history = History::default();
        history.observe(1, Some(10));
        history.observe(2, Some(20));
        history.observe(1, Some(11));
        let mut entries = vec![entry(1, 10), entry(1, 11), entry(2, 20)];
        history.order(&mut entries, Some((1, Some(11))));
        assert_eq!(
            entries.iter().map(|e| e.window_id).collect::<Vec<_>>(),
            [Some(11), Some(20), Some(10)]
        );
        let mut session = Session::new(Mode::AllWindows, entries, false, true).unwrap();
        assert_eq!(session.entries[session.selected].window_id, Some(20));
        history.observe(1, Some(10));
        session.step(false);
        assert_eq!(session.entries[session.selected].window_id, Some(10));
        session.step(false);
        assert_eq!(session.entries[session.selected].window_id, Some(11));
    }

    #[test]
    fn global_switching_retains_windowless_apps_without_promoting_sibling_windows() {
        let mut history = History::default();
        history.observe(1, Some(10));
        history.observe(2, None);
        history.observe(1, Some(11));
        let mut windowless = entry(2, 0);
        windowless.window_id = None;
        let mut entries = vec![entry(1, 10), windowless, entry(1, 11)];
        history.order(&mut entries, Some((1, Some(11))));
        assert_eq!(
            entries
                .iter()
                .map(|e| (e.pid, e.window_id))
                .collect::<Vec<_>>(),
            [(1, Some(11)), (2, None), (1, Some(10))]
        );
    }

    #[test]
    fn round_trip_ignores_intermediate_safari_windows_and_stale_activation_reads() {
        let mut history = History::default();
        history.observe(1, Some(10));
        history.observe(1, Some(11));
        history.observe(2, Some(20));
        history.expect_focus(WindowKey { pid: 1, id: 11 });
        assert!(!history.observe_activation(1, Some(10)));
        assert!(!history.observe(1, Some(10)));
        assert!(history.observe(1, Some(11)));
        assert!(!history.observe_activation(1, Some(10)));
        let mut entries = vec![entry(1, 10), entry(1, 11), entry(2, 20)];
        history.order(&mut entries, Some((1, Some(11))));
        let session = Session::new(Mode::AllWindows, entries.clone(), false, true).unwrap();
        assert_eq!(session.entries[session.selected].window_id, Some(20));

        history.expect_focus(WindowKey { pid: 2, id: 20 });
        assert!(history.observe(2, Some(20)));
        history.order(&mut entries, Some((2, Some(20))));
        let session = Session::new(Mode::AllWindows, entries, false, true).unwrap();
        assert_eq!(session.entries[session.selected].window_id, Some(11));
        history.cancel_focus();
        assert!(history.observe(1, Some(10))); // A subsequent real user focus still counts.
    }

    #[test]
    fn failed_or_interrupted_switches_never_promote_the_requested_window() {
        let mut history = History::default();
        history.observe(2, Some(20));
        history.expect_focus(WindowKey { pid: 1, id: 11 });
        assert!(!history.observe(1, Some(10)));
        history.cancel_focus();
        assert!(history.observe(1, Some(10)));
        assert_eq!(history.window_rank(1, 11), 0);

        history.expect_focus(WindowKey { pid: 1, id: 11 });
        assert!(!history.observe(3, Some(30)));
        history.cancel_focus(); // User interaction or deadline reconciliation.
        assert!(history.observe(3, Some(30)));
        assert_eq!(history.pending_focus(), None);
        assert_eq!(history.window_rank(1, 11), 0);
    }

    #[test]
    fn cross_app_focus_bounces_do_not_enter_the_lru_round_trip() {
        for finder_window in [None, Some(30)] {
            let mut history = History::default();
            history.observe(3, finder_window);
            history.observe(2, Some(20));
            history.observe(1, Some(10));
            let mut finder = entry(3, 30);
            finder.window_id = finder_window;
            let mut entries = vec![entry(1, 10), entry(2, 20), finder];

            for (target, previous) in [
                (WindowKey { pid: 2, id: 20 }, WindowKey { pid: 1, id: 10 }),
                (WindowKey { pid: 1, id: 10 }, WindowKey { pid: 2, id: 20 }),
                (WindowKey { pid: 2, id: 20 }, WindowKey { pid: 1, id: 10 }),
            ] {
                history.expect_focus(target);
                assert!(!history.observe_activation(3, finder_window));
                assert!(!history.observe(3, finder_window));
                assert_eq!(history.pending_focus(), Some(target));
                assert!(!history.focus_confirmed());
                assert_eq!(
                    history.current_focus(),
                    Some((previous.pid, Some(previous.id)))
                );
                assert!(history.observe(target.pid, Some(target.id)));
                assert!(!history.observe_activation(3, finder_window));
                assert!(!history.observe(3, finder_window));
                assert!(history.focus_confirmed());
                for settled in [false, true] {
                    if settled {
                        assert!(history.settle_focus(Some((target.pid, Some(target.id)))));
                    }
                    history.order(&mut entries, history.current_focus());
                    assert_eq!(
                        entries.iter().map(|entry| entry.pid).collect::<Vec<_>>(),
                        [target.pid, previous.pid, 3],
                    );
                    let session =
                        Session::new(Mode::AllWindows, entries.clone(), false, true).unwrap();
                    assert_eq!(session.entries[session.selected].pid, previous.pid);
                }
            }
            history.expect_focus(WindowKey { pid: 1, id: 10 });
            history.cancel_focus();
            assert!(history.observe_activation(3, finder_window));
            history.order(&mut entries, history.current_focus());
            assert_eq!(entries[0].pid, 3);
        }
    }

    #[test]
    fn closing_finder_then_round_tripping_keeps_its_placeholder_behind_both_windows() {
        let mut history = History::default();
        history.observe(1, Some(10)); // Safari
        history.observe(2, Some(20)); // Slack
        history.observe(3, Some(30)); // Finder
        history.observe(3, None);
        history.prune_windows(3, &[]);
        let mut finder = entry(3, 30);
        finder.window_id = None;
        finder.closed = true;
        let mut entries = vec![entry(1, 10), entry(2, 20), finder];
        assert_eq!(
            history.next_window_after_close(3, entries.clone()),
            Some(WindowKey { pid: 2, id: 20 }),
        );
        history.expect_focus(WindowKey { pid: 2, id: 20 });
        assert!(history.observe_activation(2, Some(20)));
        assert!(history.settle_focus(Some((2, Some(20)))));
        history.order(&mut entries, history.current_focus());
        assert_eq!(
            entries.iter().map(|entry| entry.pid).collect::<Vec<_>>(),
            [2, 3, 1],
        );

        for target in [
            WindowKey { pid: 1, id: 10 },
            WindowKey { pid: 2, id: 20 },
            WindowKey { pid: 1, id: 10 },
            WindowKey { pid: 2, id: 20 },
        ] {
            history.expect_focus(target);
            assert!(history.observe_activation(target.pid, Some(target.id)));
            assert!(!history.observe_activation(3, None));
            assert!(history.settle_focus(Some((target.pid, Some(target.id)))));
            assert_eq!(history.pending_focus(), None);
            history.order(&mut entries, history.current_focus());
            assert_eq!(entries[0].pid, target.pid);
            assert_eq!(entries[2].pid, 3);
            let session = Session::new(Mode::AllWindows, entries.clone(), false, true).unwrap();
            assert_ne!(session.entries[session.selected].pid, 3);
        }
        assert!(history.observe_activation(3, None)); // A new activation still counts.
        history.order(&mut entries, history.current_focus());
        assert_eq!(entries[0].pid, 3);
    }

    #[test]
    fn final_focus_must_match_the_window_even_after_an_activation_callback() {
        let target = WindowKey { pid: 2, id: 20 };
        for actual in [Some((3, None)), Some((2, Some(21))), None] {
            let mut history = History::default();
            history.observe(1, Some(10));
            history.expect_focus(target);
            assert!(history.observe_activation(target.pid, Some(target.id)));
            assert!(history.focus_confirmed());
            assert!(!history.settle_focus(actual));
            assert_eq!(history.pending_focus(), None);
            assert_eq!(history.current_focus(), actual);
            if let Some((pid, window)) = actual {
                let mut entries = vec![entry(1, 10), entry(2, 20), entry(pid, 0)];
                entries[2].window_id = window;
                history.order(&mut entries, actual);
                assert_eq!((entries[0].pid, entries[0].window_id), (pid, window));
            }
        }
    }

    #[test]
    fn final_focus_can_confirm_a_switch_without_an_activation_callback() {
        let mut history = History::default();
        history.observe(1, Some(10));
        history.expect_focus(WindowKey { pid: 2, id: 20 });
        assert!(history.settle_focus(Some((2, Some(20)))));
        assert_eq!(history.current_focus(), Some((2, Some(20))));
        assert!(history.window_rank(2, 20) > history.window_rank(1, 10));
    }

    #[test]
    fn fullscreen_focus_bounce_after_confirmation_does_not_replace_previous_app() {
        let mut history = History::default();
        history.observe(1, Some(11));
        history.observe(1, Some(10));
        history.observe(2, Some(20));
        history.expect_focus(WindowKey { pid: 1, id: 10 });
        assert!(!history.observe(2, Some(20)));
        assert_eq!(history.pending_focus(), Some(WindowKey { pid: 1, id: 10 }));
        assert!(history.observe_activation(1, Some(10)));
        assert!(!history.observe(1, Some(11)));
        assert!(!history.observe(1, Some(10)));

        let mut entries = vec![entry(1, 10), entry(1, 11), entry(2, 20)];
        for settled in [false, true] {
            if settled {
                assert!(history.settle_focus(Some((1, Some(10)))));
            }
            history.order(&mut entries, Some((1, Some(10))));
            let session = Session::new(Mode::AllWindows, entries.clone(), false, true).unwrap();
            assert_eq!(session.entries[session.selected].window_id, Some(20));
        }
        history.expect_focus(WindowKey { pid: 1, id: 10 });
        history.cancel_focus(); // An explicit mouse click ends the transition guard.
        assert!(history.observe(1, Some(11)));
    }
}

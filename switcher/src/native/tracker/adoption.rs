use super::{Tracker, Window, WindowKey};
use crate::discovery;
use anyhow::{Result, ensure};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub(super) struct Adoption {
    pub(super) element_id: u64,
    pub(super) attempts_left: u8,
    pub(super) due: Instant,
}

impl Tracker {
    pub fn discovery_targets(&self) -> Vec<discovery::Target> {
        self.discovery_targets_at(Instant::now())
    }

    pub(super) fn discovery_targets_at(&self, now: Instant) -> Vec<discovery::Target> {
        let mut targets: Vec<_> = self
            .apps
            .values()
            .filter_map(|app| {
                let ids: HashSet<_> = self
                    .inventory
                    .candidates
                    .get(&app.info.pid)?
                    .iter()
                    .copied()
                    .filter(|id| {
                        let key = WindowKey {
                            pid: app.info.pid,
                            id: *id,
                        };
                        !self.closed_windows.contains(&key)
                            && !self.adoptions.contains_key(&key)
                            && !self.rescans.contains_key(&key)
                    })
                    .filter(|id| {
                        app.windows
                            .by_key(WindowKey {
                                pid: app.info.pid,
                                id: *id,
                            })
                            .is_none()
                    })
                    .collect();
                (!ids.is_empty()).then_some(discovery::Target {
                    pid: app.info.pid,
                    ids,
                    rescan: None,
                })
            })
            .collect();
        for (&key, &due) in &self.rescans {
            if due.is_some_and(|at| at <= now)
                && !self.adoptions.contains_key(&key)
                && self.can_adopt(key)
                && self
                    .inventory
                    .candidates
                    .get(&key.pid)
                    .is_some_and(|ids| ids.contains(&key.id))
            {
                targets.push(discovery::Target {
                    pid: key.pid,
                    ids: HashSet::from([key.id]),
                    rescan: Some(key.id),
                });
            }
        }
        targets
    }

    pub fn discovered(&mut self, remote: discovery::RemoteWindow) -> Result<()> {
        let key = WindowKey {
            pid: remote.pid,
            id: remote.id,
        };
        if !self.can_adopt(key)
            || self.adoptions.contains_key(&key)
            || self
                .rescans
                .get(&key)
                .is_some_and(|due| due.is_none_or(|at| Instant::now() < at))
        {
            return Ok(());
        }
        ensure!(self.adoptions.len() < 1024, "AX adoption queue full");
        self.adoptions.insert(
            key,
            Adoption {
                element_id: remote.element_id,
                attempts_left: 3,
                due: Instant::now(),
            },
        );
        Ok(())
    }

    pub(super) fn can_adopt(&self, key: WindowKey) -> bool {
        self.inventory.live.contains(&key)
            && !self.closed_windows.contains(&key)
            && self
                .apps
                .get(&key.pid)
                .is_some_and(|app| app.windows.by_key(key).is_none())
    }

    pub(super) fn next_adoption(&self, now: Instant) -> Option<WindowKey> {
        self.adoptions
            .iter()
            .filter(|(_, item)| item.due <= now)
            .min_by_key(|(_, item)| item.due)
            .map(|(key, _)| *key)
    }

    pub(super) fn adopt_discovered(
        &mut self,
        key: WindowKey,
        now: Instant,
        read: Result<Window>,
    ) -> bool {
        let Some(mut item) = self.adoptions.remove(&key) else {
            return false;
        };
        if !self.can_adopt(key) {
            return false;
        }
        let Some(app) = self.apps.get_mut(&key.pid) else {
            return false;
        };
        match read.and_then(|update| {
            ensure!(update.key == key, "Discovered AX identity changed");
            Ok(update)
        }) {
            Ok(mut window) => {
                self.rescans.remove(&key);
                window.remote_id = Some(item.element_id);
                let delta = app.windows.adopt_window(window);
                self.revision += u64::from(delta.visible);
                let changed = delta.document && app.info.browser.is_some();
                self.subscribe_new(key, now);
                changed
            }
            Err(error) => {
                item.attempts_left -= 1;
                eprintln!(
                    "tiny-switcher: adopting {key:?}: {error:#}; {} attempts remaining",
                    item.attempts_left
                );
                if item.attempts_left > 0 {
                    item.due = now + Duration::from_secs(2);
                    self.adoptions.insert(key, item);
                } else if let Some(due) = self.rescans.get_mut(&key) {
                    *due = None;
                    eprintln!("tiny-switcher: rescan exhausted for {key:?}; window unresolved");
                } else if self.rescans.len() < 1024 {
                    self.rescans.insert(key, Some(now + Duration::from_secs(2)));
                } else {
                    eprintln!("tiny-switcher: rescan queue full for {key:?}; window unresolved");
                }
                false
            }
        }
    }
}

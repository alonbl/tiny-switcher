mod adoption;
mod document_tracking;
mod enumeration;
mod reconciliation;
mod scheduler;
mod window_cache;

use super::{
    AppInfo, Element, Window, WindowElements, WindowRead,
    applications::apps,
    inventory::{Inventory, inventory, onscreen_inventory},
    observers::{self, Change, Observer},
};
use crate::model::WindowKey;
use adoption::Adoption;
use anyhow::{Context, Result};
use enumeration::AppTask;
use scheduler::{Check, Source};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;
use window_cache::WindowCache;

pub struct TrackedApp {
    pub info: AppInfo,
    pub windows: WindowCache,
    app: Option<Element>,
    initializing: bool,
    windows_readable: bool,
    observer: Option<Observer>,
    focus_recovery_pending: bool,
    retry_at: Option<Instant>,
    task: Option<AppTask>,
}

#[derive(Default)]
pub struct Tracker {
    pub apps: HashMap<i32, TrackedApp>,
    inventory: Inventory,
    recovering: bool,
    sweep_active: bool,
    closed_windows: HashSet<WindowKey>,
    newly_closed: Vec<WindowKey>,
    reconciliation: VecDeque<(WindowKey, Check)>,
    metadata_retries: HashMap<WindowKey, (Instant, Change)>,
    adoptions: HashMap<WindowKey, Adoption>,
    // One delayed rescan per unresolved surface; None means its retries also failed.
    rescans: HashMap<WindowKey, Option<Instant>>,
    next_lane: scheduler::Lane,
    reads: [Option<(Source, WindowRead)>; 3],
    applications: VecDeque<i32>,
    startup_priority: Option<i32>,
    revision: u64,
}

impl Tracker {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn queue_focused(&self, pid: i32, id: Option<u32>) -> bool {
        let Some(id) = id else { return false };
        let key = WindowKey { pid, id };
        if self
            .apps
            .get(&pid)
            .and_then(|app| app.windows.by_key(key))
            .is_none()
        {
            return false;
        }
        observers::queue_changed(key, Change::Revalidate);
        true
    }

    pub fn synchronize(&mut self) -> Result<Vec<i32>> {
        self.replace_inventory(inventory()?);
        Ok(self.synchronize_apps(apps()?))
    }

    fn synchronize_apps(&mut self, infos: Vec<AppInfo>) -> Vec<i32> {
        self.sweep_active = true;
        let running: HashSet<_> = infos.iter().map(|info| info.pid).collect();
        let removed: HashSet<_> = self
            .apps
            .keys()
            .copied()
            .filter(|pid| !running.contains(pid))
            .collect();
        if !removed.is_empty() {
            self.remove_apps(&removed);
        }
        for info in infos {
            let pid = info.pid;
            self.revision += u64::from(self.apps.get(&pid).is_none_or(|app| app.info != info));
            let tracked = self
                .apps
                .entry(info.pid)
                .or_insert_with(|| TrackedApp::new(info.clone()));
            tracked.info = info;
            self.queue_periodic(pid);
        }
        self.closed_windows.retain(|key| {
            self.inventory.live.contains(key)
                && self
                    .apps
                    .get(&key.pid)
                    .is_some_and(|app| app.windows.by_key(*key).is_none())
        });
        self.adoptions.retain(|key, _| {
            self.apps.contains_key(&key.pid)
                && self.inventory.live.contains(key)
                && !self.closed_windows.contains(key)
        });
        self.rescans.retain(|key, _| {
            self.inventory.live.contains(key)
                && !self.closed_windows.contains(key)
                && self
                    .apps
                    .get(&key.pid)
                    .is_some_and(|app| app.windows.by_key(*key).is_none())
        });
        if self
            .reconciliation
            .iter()
            .all(|(_, check)| *check == Check::SubscribeNew)
        {
            self.reconciliation = self
                .apps
                .values()
                .flat_map(|app| app.windows.iter().map(|window| (window.key, Check::Live)))
                .collect();
        }
        removed.into_iter().collect()
    }

    fn replace_inventory(&mut self, inventory: Inventory) {
        if self.apps.iter().any(|(&pid, app)| {
            app.windows.is_empty()
                && self.app_windows_closed(pid)
                    != confirmed_windowless(
                        &app.windows,
                        app.windows_readable,
                        pid,
                        inventory.candidates.get(&pid),
                        &self.closed_windows,
                    )
        }) {
            self.revision += 1;
        }
        self.inventory = inventory;
    }

    pub fn remove_app(&mut self, pid: i32) {
        self.remove_apps(&HashSet::from([pid]));
    }

    fn remove_apps(&mut self, removed: &HashSet<i32>) {
        self.cancel_app_tasks(removed);
        for pid in removed {
            self.revision += u64::from(self.apps.remove(pid).is_some());
        }
        self.reconciliation
            .retain(|(key, _)| !removed.contains(&key.pid));
        self.metadata_retries
            .retain(|key, _| !removed.contains(&key.pid));
        self.adoptions.retain(|key, _| !removed.contains(&key.pid));
        self.rescans.retain(|key, _| !removed.contains(&key.pid));
        self.closed_windows
            .retain(|key| !removed.contains(&key.pid));
    }

    pub fn refresh_inventory(&mut self) -> Result<()> {
        self.replace_inventory(inventory()?);
        Ok(())
    }

    pub fn surface_ids(&self, pid: i32) -> HashSet<u32> {
        self.inventory
            .candidates
            .get(&pid)
            .cloned()
            .unwrap_or_default()
    }

    pub fn has_visible_surface(pid: i32) -> Result<bool> {
        Ok(onscreen_inventory()?.candidates.contains_key(&pid))
    }

    pub fn ready_for_handoff(
        &self,
        pid: i32,
        before: &HashSet<u32>,
        visible: impl FnOnce(i32) -> Result<bool>,
    ) -> Result<bool> {
        if self.app_windows_closed(pid) {
            return Ok(true);
        }
        // Apps can retain off-screen surfaces indefinitely. They prevent a
        // [Closed] label, but need not keep keyboard focus in an empty app.
        let Some(app) = self.apps.get(&pid) else {
            return Ok(false);
        };
        if !app.windows_readable || !app.windows.is_empty() {
            return Ok(false);
        }
        let existing = self.inventory.candidates.get(&pid).is_some_and(|ids| {
            ids.iter().all(|&id| {
                before.contains(&id) || self.closed_windows.contains(&WindowKey { pid, id })
            })
        });
        Ok(existing && !visible(pid)?)
    }

    pub fn resume(&mut self) {
        observers::reset_changes();
        self.metadata_retries.clear();
        self.adoptions.clear();
        self.rescans.clear();
        self.reads = Default::default();
        self.applications.clear();
        self.startup_priority = None;
        for app in self.apps.values_mut() {
            app.task = None;
            if app.retry_at.is_some() {
                app.retry_at = Some(Instant::now());
            }
            for window in &mut app.windows.items {
                window.subscriptions = None;
            }
        }
        self.revision += u64::from(!self.closed_windows.is_empty());
        self.closed_windows.clear();
        self.reconciliation.clear();
        self.sweep_active = false;
        self.recovering = true;
    }

    pub fn app_windows_closed(&self, pid: i32) -> bool {
        self.apps.get(&pid).is_some_and(|app| {
            confirmed_windowless(
                &app.windows,
                app.windows_readable,
                pid,
                self.inventory.candidates.get(&pid),
                &self.closed_windows,
            )
        })
    }

    pub fn confirm_windowless(&mut self, pid: i32) -> Result<bool> {
        self.confirm_windowless_with(
            pid,
            || {
                let app = Element::application(pid)?;
                let mut cursor = WindowElements::default();
                loop {
                    if cursor.step(&app)?.is_some() {
                        return Ok(false);
                    }
                    if let WindowElements::Done(complete) = cursor {
                        return Ok(complete);
                    }
                }
            },
            inventory,
        )
    }

    fn confirm_windowless_with(
        &mut self,
        pid: i32,
        ax_empty: impl FnOnce() -> Result<bool>,
        snapshot: impl FnOnce() -> Result<Inventory>,
    ) -> Result<bool> {
        if !self.app_windows_closed(pid) {
            return Ok(false);
        }
        // A window-created notification can still be queued behind the click.
        let result = ax_empty().and_then(|empty| {
            if !empty {
                return Ok(false);
            }
            self.replace_inventory(snapshot()?);
            Ok(self.app_windows_closed(pid))
        });
        if !matches!(result, Ok(true)) {
            self.queue_refresh(pid);
        }
        result
    }

    pub fn visible_representative(&self, pid: i32) -> Result<Option<WindowKey>> {
        self.visible_representative_with(pid, onscreen_inventory)
    }

    pub fn visible_pair(&self, first: WindowKey, second: WindowKey) -> Result<bool> {
        let Some(app) = self.apps.get(&first.pid) else {
            return Ok(false);
        };
        if [first, second].iter().any(|key| {
            app.windows
                .by_key(*key)
                .is_none_or(|window| window.minimized)
        }) {
            return Ok(false);
        }
        Ok(onscreen_inventory()?
            .candidates
            .get(&first.pid)
            .is_some_and(|ids| ids.contains(&first.id) && ids.contains(&second.id)))
    }

    fn visible_representative_with(
        &self,
        pid: i32,
        visible: impl FnOnce() -> Result<Inventory>,
    ) -> Result<Option<WindowKey>> {
        let Some(app) = self.apps.get(&pid) else {
            return Ok(None);
        };
        let [window] = &app.windows[..] else {
            return Ok(None);
        };
        let visible = visible()?;
        Ok(visible
            .candidates
            .get(&pid)
            .filter(|ids| ids.len() == 1 && ids.contains(&window.key.id))
            .map(|_| window.key))
    }

    pub fn live_windows(&self) -> HashSet<WindowKey> {
        self.inventory
            .live
            .difference(&self.closed_windows)
            .copied()
            .chain(
                self.apps
                    .values()
                    .flat_map(|app| app.windows.iter().map(|window| window.key)),
            )
            .collect()
    }

    fn allows_key_request(&self, pid: i32, visible: impl IntoIterator<Item = WindowKey>) -> bool {
        self.apps.get(&pid).is_some_and(|app| {
            app.allows_key_request()
                && visible.into_iter().all(|key| {
                    key.pid != pid
                        || self.closed_windows.contains(&key)
                        || app.windows.by_key(key).is_some()
                })
        })
    }

    pub fn focus(&self, key: WindowKey, allowed: impl FnMut() -> Result<bool>) -> Result<bool> {
        let window = self.window(key)?;
        let request_key = match super::inventory::visible_surfaces() {
            Ok(surfaces) => {
                self.allows_key_request(key.pid, surfaces.into_iter().map(|(key, _)| key))
            }
            Err(error) => {
                eprintln!("tiny-switcher: cannot check visible siblings of {key:?}: {error:#}");
                false
            }
        };
        window.focus(request_key, allowed)
    }

    pub fn close(&self, key: WindowKey) -> Result<()> {
        self.window(key)?.close()
    }

    fn window(&self, key: WindowKey) -> Result<&Window> {
        self.apps
            .get(&key.pid)
            .and_then(|a| a.windows.by_key(key))
            .with_context(|| format!("Selected window {} has closed", key.id))
    }
}

impl TrackedApp {
    fn allows_key_request(&self) -> bool {
        // Even an off-content focus event can dismiss a sibling dialog.
        !self.initializing
            && self.windows_readable
            && !self
                .task
                .as_ref()
                .is_some_and(AppTask::refreshing_inventory)
            && self.windows.iter().all(|w| w.standard)
    }

    fn new(info: AppInfo) -> Self {
        Self {
            info,
            windows: WindowCache::default(),
            app: None,
            initializing: true,
            windows_readable: false,
            observer: None,
            focus_recovery_pending: false,
            retry_at: None,
            task: None,
        }
    }
}

fn confirmed_windowless(
    windows: &[Window],
    readable: bool,
    pid: i32,
    candidates: Option<&HashSet<u32>>,
    closed: &HashSet<WindowKey>,
) -> bool {
    readable
        && windows.is_empty()
        && candidates
            .into_iter()
            .flatten()
            .all(|id| closed.contains(&WindowKey { pid, id: *id }))
}

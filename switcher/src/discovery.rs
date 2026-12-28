use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::{Event, STOP, native};

pub struct Target {
    pub pid: i32,
    pub ids: HashSet<u32>,
    pub rescan: Option<u32>,
}

pub struct RemoteWindow {
    pub pid: i32,
    pub id: u32,
    pub element_id: u64,
}

struct Request {
    targets: Vec<Target>,
    restart: bool,
}

#[derive(Default)]
struct Progress {
    ids: HashSet<u32>,
    cursor: u64,
    retry_element: Option<u64>,
    consecutive_failures: u8,
    spent: Duration,
    retry_at: Option<Instant>,
}

impl Progress {
    fn update(&mut self, ids: &HashSet<u32>) {
        if !ids.is_subset(&self.ids) {
            *self = Self::default();
        }
        self.ids.clone_from(ids);
    }

    fn scan(
        &mut self,
        pid: i32,
        budget: Duration,
        mut probe: impl FnMut(i32, &HashSet<u32>, u64) -> Result<Option<u32>>,
    ) -> Vec<RemoteWindow> {
        let start = Instant::now();
        let mut remaining = self.ids.clone();
        let mut found = Vec::new();
        while start.elapsed() < budget && !remaining.is_empty() && !STOP.load(Ordering::Relaxed) {
            let retry = self.retry_element.take();
            let element_id = match retry {
                Some(id) => id,
                None => {
                    let Some(next) = self.cursor.checked_add(1) else {
                        eprintln!("tiny-switcher: AX element ID space exhausted for PID {pid}");
                        self.spent = Duration::from_secs(5);
                        break;
                    };
                    std::mem::replace(&mut self.cursor, next)
                }
            };
            match probe(pid, &remaining, element_id) {
                Ok(id) => {
                    self.consecutive_failures = 0;
                    if let Some(id) = id
                        && remaining.remove(&id)
                    {
                        found.push(RemoteWindow {
                            pid,
                            id,
                            element_id,
                        });
                    }
                }
                Err(_) if retry.is_none() => self.retry_element = Some(element_id),
                Err(error) => {
                    eprintln!(
                        "tiny-switcher: discovery PID {pid}, element {element_id}: {error:#}"
                    );
                    // Only a run of distinct failing tokens warrants app-wide backoff.
                    self.consecutive_failures += 1;
                    if self.consecutive_failures == 3 {
                        self.consecutive_failures = 0;
                        self.retry_at = Some(Instant::now() + Duration::from_secs(2));
                        break;
                    }
                }
            }
        }
        found
    }
}

pub struct Discovery {
    requests: Option<SyncSender<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl Discovery {
    pub fn start(events: SyncSender<Event>) -> Self {
        Self::start_with_scan(events, |pid, state, budget| {
            anyhow::ensure!(
                pid != std::process::id() as i32,
                "Cannot scan own AppKit elements off-main"
            );
            Ok(state.scan(pid, budget, native::probe_window))
        })
    }

    fn start_with_scan(
        events: SyncSender<Event>,
        mut scan: impl FnMut(i32, &mut Progress, Duration) -> Result<Vec<RemoteWindow>> + Send + 'static,
    ) -> Self {
        let (requests, receiver) = sync_channel::<Request>(1);
        let worker = std::thread::spawn(move || {
            let mut progress = HashMap::<_, Progress>::new();
            let mut last = (0, None);
            for Request {
                mut targets,
                restart,
            } in receiver
            {
                if STOP.load(Ordering::Relaxed) {
                    break;
                }
                if restart {
                    progress.clear();
                    last = (0, None);
                }
                // A failed adoption gets its own budget and cursor, not a restart
                // of every outstanding surface for the same application.
                let active: HashSet<_> = targets.iter().map(|t| (t.pid, t.rescan)).collect();
                progress.retain(|key, _| active.contains(key));
                targets.sort_by_key(|t| {
                    let key = (t.pid, t.rescan);
                    (key <= last, key)
                });
                let job_start = Instant::now();
                let mut more = false;
                for target in targets {
                    if STOP.load(Ordering::Relaxed) {
                        break;
                    }
                    if job_start.elapsed() >= Duration::from_millis(250) {
                        more = true;
                        break;
                    }
                    last = (target.pid, target.rescan);
                    let state = progress.entry(last).or_default();
                    state.update(&target.ids);
                    if state.spent >= Duration::from_secs(5)
                        || state.retry_at.is_some_and(|due| Instant::now() < due)
                    {
                        continue;
                    }
                    let start = Instant::now();
                    let mut incomplete = false;
                    state.retry_at = None;
                    match scan(target.pid, state, Duration::from_millis(50)) {
                        Ok(found) => {
                            incomplete = state.retry_at.is_none() && found.len() < target.ids.len();
                            if !found.is_empty()
                                && events.try_send(Event::Discovered(found)).is_err()
                            {
                                eprintln!("tiny-switcher: discovery event queue full or closed");
                                STOP.store(true, Ordering::Relaxed);
                                return;
                            }
                        }
                        Err(error) => {
                            state.retry_at = Some(Instant::now() + Duration::from_secs(2));
                            eprintln!("tiny-switcher: discovery PID {}: {error:#}", target.pid);
                        }
                    }
                    state.spent += start.elapsed();
                    more |= incomplete && state.spent < Duration::from_secs(5);
                    if state.spent >= Duration::from_secs(5) {
                        eprintln!(
                            "tiny-switcher: bounded AX discovery paused for PID {}; remaining WindowServer surfaces are unresolved, not confirmed windows",
                            target.pid
                        );
                    }
                }
                if events.try_send(Event::DiscoveryFinished { more }).is_err() {
                    eprintln!("tiny-switcher: cannot report discovery completion");
                    STOP.store(true, Ordering::Relaxed);
                    break;
                }
            }
        });
        Self {
            requests: Some(requests),
            worker: Some(worker),
        }
    }

    pub fn submit(&self, targets: Vec<Target>, restart: bool) -> Result<()> {
        self.requests
            .as_ref()
            .context("Discovery worker stopped")?
            .try_send(Request { targets, restart })
            .context("Discovery queue full or closed")
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("tiny-switcher: discovery worker panicked");
        }
    }
}

#[cfg(test)]
#[path = "../../tests/src/discovery.rs"]
mod tests;

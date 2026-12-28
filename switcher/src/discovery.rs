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
    spent: Duration,
    retry_at: Option<Instant>,
}

impl Progress {
    fn update(&mut self, ids: &HashSet<u32>) {
        if !ids.is_subset(&self.ids) {
            self.cursor = 0;
            self.spent = Duration::ZERO;
            self.retry_at = None;
        }
        self.ids.clone_from(ids);
    }
}

pub struct Discovery {
    requests: Option<SyncSender<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl Discovery {
    pub fn start(events: SyncSender<Event>) -> Self {
        Self::start_with_scan(events, native::scan_windows)
    }

    fn start_with_scan(
        events: SyncSender<Event>,
        mut scan: impl FnMut(i32, &HashSet<u32>, u64, Duration) -> Result<(u64, Vec<RemoteWindow>)>
        + Send
        + 'static,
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
                    match scan(
                        target.pid,
                        &target.ids,
                        state.cursor,
                        Duration::from_millis(50),
                    ) {
                        Ok((cursor, found)) => {
                            state.cursor = cursor;
                            incomplete = found.len() < target.ids.len();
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

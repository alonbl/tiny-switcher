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
            let mut progress = HashMap::<i32, Progress>::new();
            let mut last_pid = 0;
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
                    last_pid = 0;
                }
                progress.retain(|pid, _| targets.iter().any(|target| target.pid == *pid));
                targets.sort_by_key(|target| (target.pid <= last_pid, target.pid));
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
                    last_pid = target.pid;
                    let state = progress.entry(target.pid).or_default();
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
mod tests {
    use super::*;

    fn batch(receiver: &std::sync::mpsc::Receiver<Event>) -> (Vec<RemoteWindow>, bool) {
        let mut windows = Vec::new();
        loop {
            match receiver.recv_timeout(Duration::from_secs(3)).unwrap() {
                Event::Discovered(found) => windows.extend(found),
                Event::DiscoveryFinished { more } => return (windows, more),
                _ => panic!("Unexpected discovery event"),
            }
        }
    }

    #[test]
    fn unfinished_scan_requests_follow_up_and_preserves_its_cursor() {
        let (events, receiver) = sync_channel(8);
        let discovery = Discovery::start_with_scan(events, |pid, ids, cursor, _| {
            let (id, next) = match cursor {
                0 => (10, 8_000),
                8_000 => (11, 9_000),
                _ => panic!("Discovery lost its scan position"),
            };
            assert!(ids.contains(&id));
            Ok((
                next,
                vec![RemoteWindow {
                    pid,
                    id,
                    element_id: cursor,
                }],
            ))
        });
        discovery
            .submit(
                vec![Target {
                    pid: 1,
                    ids: HashSet::from([10, 11]),
                }],
                false,
            )
            .unwrap();
        let (windows, more) = batch(&receiver);
        assert_eq!(
            windows.iter().map(|window| window.id).collect::<Vec<_>>(),
            [10]
        );
        assert!(more);
        discovery
            .submit(
                vec![Target {
                    pid: 1,
                    ids: HashSet::from([11]),
                }],
                false,
            )
            .unwrap();
        let (windows, more) = batch(&receiver);
        assert_eq!(
            windows.iter().map(|window| window.id).collect::<Vec<_>>(),
            [11]
        );
        assert!(!more);
    }

    #[test]
    fn failed_scan_backs_off_until_new_surfaces_arrive() {
        use std::sync::{Arc, atomic::AtomicUsize};

        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let (events, receiver) = sync_channel(8);
        let discovery = Discovery::start_with_scan(events, move |_, _, _, _| {
            count.fetch_add(1, Ordering::Relaxed);
            anyhow::bail!("Fixture app is unresponsive")
        });
        for _ in 0..2 {
            discovery
                .submit(
                    vec![Target {
                        pid: 1,
                        ids: HashSet::from([10]),
                    }],
                    false,
                )
                .unwrap();
            let (windows, more) = batch(&receiver);
            assert!(windows.is_empty());
            assert!(!more);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        discovery
            .submit(
                vec![Target {
                    pid: 1,
                    ids: HashSet::from([10, 11]),
                }],
                false,
            )
            .unwrap();
        let (_, more) = batch(&receiver);
        assert!(!more);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn partial_discovery_keeps_scan_progress_but_new_surfaces_restart_it() {
        let mut progress = Progress::default();
        progress.update(&HashSet::from([10, 11]));
        progress.cursor = 8_000;
        progress.spent = Duration::from_millis(50);
        progress.update(&HashSet::from([11]));
        assert_eq!(progress.cursor, 8_000);
        assert_eq!(progress.spent, Duration::from_millis(50));
        progress.update(&HashSet::from([11, 12]));
        assert_eq!(progress.cursor, 0);
        assert_eq!(progress.spent, Duration::ZERO);
    }

    #[test]
    fn workspace_recovery_restarts_the_same_surfaces_after_partial_and_failed_scans() {
        let (events, receiver) = sync_channel(8);
        let mut calls = 0;
        let discovery = Discovery::start_with_scan(events, move |pid, _, cursor, _| {
            calls += 1;
            assert_eq!(cursor, 0, "Workspace recovery must retire the old cursor");
            match calls {
                1 => Ok((8_000, Vec::new())),
                2 => anyhow::bail!("Fixture app is still locked"),
                3 => Ok((
                    1,
                    vec![RemoteWindow {
                        pid,
                        id: 10,
                        element_id: 0,
                    }],
                )),
                _ => panic!("Unexpected scan"),
            }
        });
        for restart in [false, true, true] {
            discovery
                .submit(
                    vec![Target {
                        pid: 1,
                        ids: HashSet::from([10]),
                    }],
                    restart,
                )
                .unwrap();
            let (windows, more) = batch(&receiver);
            if !restart {
                assert!(windows.is_empty());
                assert!(more);
            } else if let Some(window) = windows.first() {
                assert_eq!(window.id, 10);
                assert!(!more);
                return;
            } else {
                assert!(!more);
            }
        }
        panic!("Workspace recovery did not retry the backed-off scan");
    }
}

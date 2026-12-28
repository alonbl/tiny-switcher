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
fn failed_tokens_retry_once_without_losing_matches_or_rewinding() {
    let mut progress = Progress::default();
    progress.update(&HashSet::from([10, 11]));
    let mut attempts = Vec::new();
    let found = progress.scan(1, Duration::from_secs(1), |_, _, id| {
        attempts.push(id);
        match id {
            0 => Ok(Some(10)),
            1 => anyhow::bail!("stale token"),
            2 if attempts.len() == 4 => anyhow::bail!("temporary role failure"),
            2 => Ok(Some(11)),
            _ => panic!("scan continued after all matches"),
        }
    });
    assert_eq!(attempts, [0, 1, 1, 2, 2]);
    assert_eq!(found.iter().map(|w| w.id).collect::<Vec<_>>(), [10, 11]);
    assert_eq!(progress.cursor, 3);
    assert!(progress.retry_at.is_none());
}

#[test]
fn delayed_probe_recovers_a_window_without_rewinding_or_repeating_forever() {
    let mut progress = Progress::default();
    progress.update(&HashSet::from([10, 11]));
    let found = progress.scan(1, Duration::from_secs(1), |_, _, id| match id {
        0 => Ok(Some(10)),
        1..=3 => anyhow::bail!("temporary timeout"),
        _ => unreachable!(),
    });
    assert_eq!(found[0].id, 10);
    progress.update(&HashSet::from([11]));
    progress.spent = SCAN_LIMIT;
    assert!(progress.has_work());
    assert!(
        progress
            .scan(1, Duration::ZERO, |_, _, _| unreachable!())
            .is_empty()
    );
    for (due, _) in &mut progress.delayed {
        *due = Instant::now();
    }
    let failed = progress.scan(1, Duration::from_secs(1), |_, _, id| {
        assert_eq!(id, 1);
        anyhow::bail!("permanent failure")
    });
    assert!(failed.is_empty());
    let recovered = progress.scan(1, Duration::from_secs(1), |_, _, id| {
        assert_eq!(id, 2);
        Ok(Some(11))
    });
    assert_eq!(recovered[0].id, 11);
    assert_eq!(progress.cursor, 4);
    assert_eq!(progress.delayed.len(), 1);
    assert_eq!(progress.delayed[0].1, 3);
}

#[test]
fn widespread_probe_errors_deliver_partial_results_before_backing_off() {
    let (events, receiver) = sync_channel(8);
    let discovery = Discovery::start_with_scan(events, |pid, state, budget| {
        assert_eq!(state.cursor, 0);
        Ok(state.scan(pid, budget, |_, _, id| {
            if id == 0 {
                return Ok(Some(10));
            }
            assert!(id <= 3);
            anyhow::bail!("unresponsive app")
        }))
    });
    for ids in [HashSet::from([10, 11]), HashSet::from([11])] {
        let first = ids.contains(&10);
        discovery
            .submit(
                vec![Target {
                    pid: 1,
                    ids,
                    rescan: None,
                }],
                false,
            )
            .unwrap();
        let (found, more) = batch(&receiver);
        assert_eq!(found.len(), usize::from(first));
        assert!(!more);
    }
}

#[test]
fn unfinished_scan_requests_follow_up_and_preserves_its_cursor() {
    let (events, receiver) = sync_channel(8);
    let discovery = Discovery::start_with_scan(events, |pid, state, _| {
        let cursor = state.cursor;
        let (id, next) = match cursor {
            0 => (10, 8_000),
            8_000 => (11, 9_000),
            _ => panic!("Discovery lost its scan position"),
        };
        assert!(state.ids.contains(&id));
        state.cursor = next;
        Ok(vec![RemoteWindow {
            pid,
            id,
            element_id: cursor,
        }])
    });
    discovery
        .submit(
            vec![Target {
                rescan: None,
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
                rescan: None,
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
    let discovery = Discovery::start_with_scan(events, move |_, _, _| {
        count.fetch_add(1, Ordering::Relaxed);
        anyhow::bail!("Fixture app is unresponsive")
    });
    for _ in 0..2 {
        discovery
            .submit(
                vec![Target {
                    rescan: None,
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
                rescan: None,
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
    let discovery = Discovery::start_with_scan(events, move |pid, state, _| {
        calls += 1;
        assert_eq!(
            state.cursor, 0,
            "Workspace recovery must retire the old cursor"
        );
        match calls {
            1 => {
                state.cursor = 8_000;
                Ok(Vec::new())
            }
            2 => anyhow::bail!("Fixture app is still locked"),
            3 => Ok(vec![RemoteWindow {
                pid,
                id: 10,
                element_id: 0,
            }]),
            _ => panic!("Unexpected scan"),
        }
    });
    for restart in [false, true, true] {
        discovery
            .submit(
                vec![Target {
                    rescan: None,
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

#[test]
fn exhausted_adoption_rescans_from_zero_without_rewinding_other_windows() {
    let (events, receiver) = sync_channel(8);
    let discovery = Discovery::start_with_scan(events, |pid, state, _| {
        if state.ids.contains(&10) {
            assert_eq!(state.cursor, 0);
            state.cursor = 8000;
            Ok(vec![RemoteWindow {
                pid,
                id: 10,
                element_id: 42,
            }])
        } else {
            assert_eq!(state.cursor, 8000);
            state.cursor = 9000;
            Ok(Vec::new())
        }
    });
    let target = |ids, rescan| Target {
        pid: 1,
        ids,
        rescan,
    };
    discovery
        .submit(vec![target(HashSet::from([10, 11]), None)], false)
        .unwrap();
    assert_eq!(batch(&receiver).0.len(), 1);
    discovery
        .submit(
            vec![
                target(HashSet::from([11]), None),
                target(HashSet::from([10]), Some(10)),
            ],
            false,
        )
        .unwrap();
    let (windows, more) = batch(&receiver);
    assert_eq!(windows[0].element_id, 42);
    assert!(more);
}

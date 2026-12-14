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

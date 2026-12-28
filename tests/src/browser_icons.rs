use super::*;

#[test]
fn overflowing_batches_serve_the_tail_before_retries_even_when_metadata_changes() {
    let mut batches = Batches::default();
    let mut windows: Vec<_> = (1..=130)
        .map(|id| favicons::WindowRequest {
            key: WindowKey { pid: 1, id },
            browser: favicons::Browser::Safari,
            page_id: Some(id.into()),
            url: Some(format!("https://example.test/{id}")),
            url_pending: false,
        })
        .collect();
    batches.update(windows.clone(), false);
    assert_eq!(batches.next(1).unwrap().windows.len(), 64);
    batches.draining = true;
    windows[64].url_pending = true;
    windows.remove(65);
    batches.update(windows.clone(), true);
    assert!(batches.next(1).is_none());
    batches.draining = false;
    let second = batches.next(1).unwrap();
    assert!(second.windows[0].url_pending);
    assert_eq!(second.windows[1].key.id, 67);
    batches.update(windows, true);
    let third = batches.next(1).unwrap();
    assert_eq!(third.windows[0].key.id, 130);
    assert_eq!(third.windows[1].key.id, 1);
}

#[test]
fn stable_sessions_sleep_until_metadata_changes_or_a_deadline_arrives() {
    let now = Instant::now();
    let mut schedule = Schedule::default();
    assert!(!schedule.due(now + Duration::from_secs(600)));
    schedule.changed = true;
    assert!(schedule.due(now));
    schedule.changed = false;
    schedule.documents_at = Some(now + Duration::from_secs(2));
    assert!(!schedule.due(now));
    assert!(schedule.due(now + Duration::from_secs(2)));
    schedule.reload_at = Some(now + Duration::from_secs(1));
    assert!(schedule.due(now + Duration::from_secs(1)));
}

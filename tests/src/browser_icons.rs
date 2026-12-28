use super::*;
use crate::model::DocumentRevision;

fn target() -> DocumentTarget {
    DocumentTarget {
        key: WindowKey { pid: 1, id: 2 },
        browser: favicons::Browser::Firefox,
        revision: DocumentRevision(3),
        remote_id: Some(4),
    }
}

impl BrowserIcons {
    pub(crate) fn block_document_read(
        &mut self,
        generation: SessionGeneration,
        events: SyncSender<Event>,
    ) {
        let (started, start) = sync_channel(1);
        self.reader = Reader::start(events, move |_, cancelled| {
            started.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while !cancelled.load(Ordering::Relaxed) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(
                cancelled.load(Ordering::Relaxed),
                "Read blocked gesture processing"
            );
            Ok(None)
        });
        self.reader.submit(generation, target()).unwrap();
        start.recv_timeout(Duration::from_secs(2)).unwrap();
    }
}

#[test]
fn document_reader_is_serial_and_retires_results_on_session_or_workspace_change() {
    let (events, results) = sync_channel(1);
    let caller = std::thread::current().id();
    let mut reader = Reader::start(events, move |target, _| {
        assert_ne!(std::thread::current().id(), caller);
        assert_eq!(target.remote_id, Some(4));
        Ok(Some("https://example.test/".into()))
    });
    reader
        .submit(SessionGeneration::fixture(7), target())
        .unwrap();
    assert!(
        reader
            .submit(SessionGeneration::fixture(8), target())
            .is_err()
    );
    let Event::BrowserDocument(document) = results.recv_timeout(Duration::from_secs(2)).unwrap()
    else {
        panic!("unexpected worker result")
    };
    assert!(document.read.current(Some(SessionGeneration::fixture(7))));
    assert!(!document.read.current(Some(SessionGeneration::fixture(8))));
    assert!(!document.read.current(None));
    reader.cancel();
    assert!(!document.read.current(Some(SessionGeneration::fixture(7))));
}

#[test]
fn shutdown_cancels_and_joins_the_active_document_read_without_delivery() {
    let (events, results) = sync_channel(1);
    let (started, start) = sync_channel(1);
    let (finished, finish) = sync_channel(1);
    let mut reader = Reader::start(events, move |_, cancelled| {
        started.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !cancelled.load(Ordering::Relaxed) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        finished.send(()).unwrap();
        Ok(None)
    });
    reader
        .submit(SessionGeneration::fixture(7), target())
        .unwrap();
    start.recv_timeout(Duration::from_secs(2)).unwrap();
    drop(reader);
    finish.try_recv().unwrap();
    assert!(results.try_recv().is_err());
}

#[test]
fn retry_backoff_coalesces_and_caps_delays() {
    let mut schedule = Schedule::default();
    let page = PageId::new(1).unwrap();
    let windows = vec![favicons::WindowRequest {
        key: target().key,
        browser: favicons::Browser::Firefox,
        page_id: Some(page),
        url: None,
        url_pending: false,
    }];
    let mut batches = Batches::default();
    let mut now = Instant::now();
    for millis in [500, 1000, 2000, 4000, 8000, 8000] {
        let deadline = now + Duration::from_millis(millis);
        assert_eq!(schedule.decode.schedule(page, now), deadline);
        assert_eq!(
            schedule
                .decode
                .schedule(page, now + Duration::from_millis(50)),
            deadline
        );
        assert!(
            !schedule
                .due(deadline - Duration::from_millis(1), None)
                .icons
        );
        assert!(schedule.due(deadline, None).icons);
        batches.update(windows.clone(), &mut schedule.decode, deadline);
        assert!(!schedule.due(deadline, None).icons);
        now = deadline;
    }
}

#[test]
fn one_attempt_per_batch_advances_past_failures_without_backing_off_the_tail() {
    let mut now = Instant::now();
    let mut batches = Batches::default();
    let mut windows: Vec<_> = (1..=5)
        .map(|id| favicons::WindowRequest {
            key: WindowKey { pid: 1, id },
            browser: favicons::Browser::Firefox,
            page_id: PageId::new(id.into()),
            url: Some(format!("https://example.test/{id}")),
            url_pending: false,
        })
        .collect();
    let mut decode = DecodeRetries::default();
    batches.update(windows.clone(), &mut decode, now);
    for id in [1, 2, 4, 5, 1, 2] {
        let request = batches.next(SessionGeneration::INITIAL).unwrap();
        let first = &request.windows[0];
        assert_eq!(first.key.id, id);
        assert_eq!(first.url_pending, id == 2);
        let key = first.key;
        let icon = favicons::Icon {
            pid: key.pid,
            window_id: id,
            page_id: first.page_id,
            data: None,
            status: String::new(),
        };
        if windows.len() == 5 {
            windows[1].url_pending = true;
            windows.remove(2);
        }
        now += Duration::from_secs(2);
        batches.update(windows.clone(), &mut decode, now);
        let loaded = favicons::Batch {
            request,
            icons: vec![icon],
            retry: HashMap::from([(key, favicons::RetryReason::Read)]),
        };
        assert_eq!(batches.accept(loaded, now).len(), 1);
        assert_eq!(batches.pending.len(), windows.len() - 1);
    }
    assert_eq!(
        batches.retries.entries[&windows[1].key].delay,
        Duration::from_secs(1)
    );
    assert_eq!(
        batches.retries.entries[&windows[2].key].delay,
        Duration::from_millis(500)
    );
}

#[test]
fn overflowing_batches_serve_the_tail_before_retries_even_when_metadata_changes() {
    let now = Instant::now();
    let mut batches = Batches::default();
    let mut windows: Vec<_> = (1..=130)
        .map(|id| favicons::WindowRequest {
            key: WindowKey { pid: 1, id },
            browser: favicons::Browser::Safari,
            page_id: PageId::new(id.into()),
            url: Some(format!("https://example.test/{id}")),
            url_pending: false,
        })
        .collect();
    let mut decode = DecodeRetries::default();
    let pages = batches.update(windows.clone(), &mut decode, now);
    assert_eq!(pages.len(), windows.len());
    let first = batches.next(SessionGeneration::INITIAL).unwrap();
    assert_eq!(first.windows.len(), 64);
    let icons = first
        .windows
        .iter()
        .map(|request| favicons::Icon {
            pid: request.key.pid,
            window_id: request.key.id,
            page_id: request.page_id,
            data: None,
            status: String::new(),
        })
        .collect();
    windows[1].page_id = PageId::new(200);
    let pages = batches.update(windows.clone(), &mut decode, now);
    assert_eq!(pages.len(), 1);
    assert_eq!(
        (pages[0].window_id, pages[0].page_id),
        (2, PageId::new(200))
    );
    let loaded = favicons::Batch {
        request: first,
        icons,
        retry: HashMap::from([
            (windows[0].key, favicons::RetryReason::Read),
            (windows[1].key, favicons::RetryReason::Read),
        ]),
    };
    assert_eq!(batches.accept(loaded, now).len(), 63);
    assert!(!batches.retries.entries.contains_key(&windows[1].key));
    batches.draining = true;
    windows[64].url_pending = true;
    windows.remove(65);
    assert!(batches.update(windows.clone(), &mut decode, now).is_empty());
    assert!(batches.next(SessionGeneration::INITIAL).is_none());
    batches.draining = false;
    let second = batches.next(SessionGeneration::INITIAL).unwrap();
    assert!(second.windows[0].url_pending);
    assert_eq!(second.windows[1].key.id, 67);
    batches.update(windows, &mut decode, now + Duration::from_millis(500));
    let third = batches.next(SessionGeneration::INITIAL).unwrap();
    assert_eq!(third.windows[0].key.id, 130);
    assert_eq!(third.windows[1].key.id, 2);
    assert_eq!(third.windows[2].key.id, 1);
    assert_eq!(third.windows.len(), 3);
    assert!(batches.next(SessionGeneration::INITIAL).is_none());
}

#[test]
fn decode_retry_only_reloads_the_failed_page() {
    let mut batches = Batches::default();
    let now = Instant::now();
    let windows: Vec<_> = (1..=2)
        .map(|id| favicons::WindowRequest {
            key: WindowKey { pid: 1, id },
            browser: favicons::Browser::Firefox,
            page_id: PageId::new(id.into()),
            url: None,
            url_pending: false,
        })
        .collect();
    let mut schedule = Schedule::default();
    batches.update(windows.clone(), &mut schedule.decode, now);
    assert_eq!(
        batches
            .next(SessionGeneration::INITIAL)
            .unwrap()
            .windows
            .len(),
        2
    );
    let due = schedule.decode.schedule(PageId::new(2).unwrap(), now);
    let later = schedule
        .decode
        .schedule(PageId::new(1).unwrap(), now + Duration::from_millis(100));
    assert!(schedule.due(due, None).icons);
    batches.update(windows.clone(), &mut schedule.decode, due);
    assert!(batches.next(SessionGeneration::INITIAL).unwrap().windows == windows[1..]);
    assert!(!schedule.due(due, None).icons);
    assert!(schedule.due(later, None).icons);
    batches.update(windows[1..].to_vec(), &mut schedule.decode, due);
    assert!(!schedule.due(later, None).icons);
}

#[test]
fn stable_sessions_sleep_until_metadata_changes_or_a_deadline_arrives() {
    let now = Instant::now();
    let mut schedule = Schedule::default();
    assert_eq!(
        schedule.due(now + Duration::from_secs(600), None),
        Due::default()
    );
    schedule.changed = true;
    assert_eq!(
        schedule.due(now, None),
        Due {
            documents: true,
            icons: true
        }
    );
    schedule.pause_until = Some(now + Duration::from_secs(1));
    let icons_only = Due {
        documents: false,
        icons: true,
    };
    assert_eq!(schedule.due(now, None), icons_only);
    schedule.changed = false;
    schedule.documents_at = Some(now + Duration::from_secs(2));
    assert_eq!(schedule.due(now, None), Due::default());
    assert_eq!(schedule.due(now, Some(now)), icons_only);
    assert_eq!(
        schedule.due(now + Duration::from_secs(2), None),
        Due {
            documents: true,
            icons: false
        }
    );
    let at = schedule.decode.schedule(PageId::new(1).unwrap(), now);
    assert_eq!(schedule.due(at, None), icons_only);
}

use super::*;

fn lookup(db: &Connection, root: &Path, raw: &str) -> Result<Option<CachedIcon>> {
    lookup_with(db, root, raw, |icon, _| Ok(icon))
}

#[test]
fn unusable_safari_page_files_allow_site_icons_without_losing_retries() {
    let root =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE page_url (url TEXT, uuid TEXT);
      INSERT INTO page_url VALUES ('https://example.test/page','abc'), ('https://example.test/','def');").unwrap();
    let dir = root.path().join("favicons");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(format!("{:X}", md5::compute(b"def"))), [2]).unwrap();
    let path = dir.join(format!("{:X}", md5::compute(b"abc")));
    let stop = Arc::new(AtomicBool::new(false));
    let read = || {
        safari_icon(
            &db,
            root.path(),
            "https://example.test/page",
            &stop,
            Instant::now() + BATCH_TIMEOUT,
        )
        .unwrap()
        .unwrap()
    };
    for size in [None, Some(0), Some(MAXIMUM_ICON_BYTES + 1)] {
        if let Some(size) = size {
            std::fs::write(&path, vec![1; size]).unwrap();
        }
        let icon = read();
        assert!(icon.site_icon && icon.retry);
        assert_eq!(icon.data, [2]);
    }
    std::fs::write(path, [1]).unwrap();
    let icon = read();
    assert!(!icon.site_icon && !icon.retry);
    assert_eq!(icon.data, [1]);
}

#[test]
fn exact_page_lookup_handles_fragments_and_safari_slashes_before_site_fallback() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE page_url (url TEXT, uuid TEXT);
        INSERT INTO page_url VALUES ('https://example.test/a', 'abc');
        INSERT INTO page_url VALUES ('https://example.test/b', 'def');",
    )
    .unwrap();
    let root = Path::new("/fixture");
    assert_eq!(
        lookup(&db, root, "https://example.test/a/#part").unwrap(),
        Some(CachedIcon {
            path: root.join("favicons/900150983CD24FB0D6963F7D28E17F72"),
            site_icon: false,
        })
    );
    assert_ne!(
        lookup(&db, root, "https://example.test/a").unwrap(),
        lookup(&db, root, "https://example.test/b").unwrap()
    );
    assert!(
        lookup(&db, root, "https://example.test/unknown")
            .unwrap()
            .unwrap()
            .site_icon
    );
    assert!(lookup(&db, root, "file:///private/file").unwrap().is_none());
    assert!(
        lookup(&db, root, "https://example.test/a?query=/")
            .unwrap()
            .unwrap()
            .site_icon
    );
}

#[test]
fn site_fallback_prefers_root_then_shared_icon_and_never_crosses_origins() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE page_url (url TEXT, uuid TEXT);
         INSERT INTO page_url VALUES ('https://mail.example.test/mail/u/0?view=1', 'abc');
         INSERT INTO page_url VALUES ('https://mail.example.test/mail/u/1#inbox', 'abc');
         INSERT INTO page_url VALUES ('https://mail.example.test/special', 'def');",
    )
    .unwrap();
    let root = Path::new("/fixture");
    let requested = "https://mail.example.test/mail/u/0/#inbox";
    let icon = lookup(&db, root, requested).unwrap().unwrap();
    assert!(icon.site_icon);
    assert_eq!(
        icon.path,
        root.join("favicons/900150983CD24FB0D6963F7D28E17F72")
    );
    for unrelated in [
        "https://example.test/",
        "https://mail.example.test.evil/",
        "http://mail.example.test/",
        "https://mail.example.test:8443/",
        "https://mail.example.test@other.test/",
    ] {
        assert!(lookup(&db, root, unrelated).unwrap().is_none());
    }
    db.execute(
        "INSERT INTO page_url VALUES ('https://mail.example.test/', 'def')",
        [],
    )
    .unwrap();
    let site = lookup(&db, root, requested).unwrap().unwrap();
    assert!(site.site_icon);
    assert_ne!(site.path, icon.path);
    db.execute("INSERT INTO page_url VALUES (?1, 'abc')", [requested])
        .unwrap();
    let exact = lookup(&db, root, requested).unwrap().unwrap();
    assert!(!exact.site_icon);
    assert_eq!(exact.path, icon.path);
}

#[test]
fn site_matching_treats_sql_wildcards_in_hostnames_literally() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE page_url (url TEXT, uuid TEXT);
         INSERT INTO page_url VALUES ('https://mailxexample.test/page', 'abc');",
    )
    .unwrap();
    assert!(
        lookup(
            &db,
            Path::new("/fixture"),
            "https://mail_example.test/inbox"
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn incompatible_database_is_an_error_not_a_cached_miss() {
    let db = Connection::open_in_memory().unwrap();
    assert!(lookup(&db, Path::new("/fixture"), "https://example.test/").is_err());
}

fn expensive_query(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "WITH RECURSIVE numbers(n) AS (
            VALUES(0) UNION ALL SELECT n + 1 FROM numbers WHERE n < 100000000
         ) SELECT sum(n) FROM numbers",
        [],
        |row| row.get(0),
    )?)
}

#[test]
fn query_deadline_interrupts_sqlite_and_does_not_poison_later_queries() {
    let db = Connection::open_in_memory().unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let start = Instant::now();
    let error = query(&db, &cancelled, Duration::from_millis(20), expensive_query).unwrap_err();
    assert!(
        error.to_string().contains("execution deadline"),
        "{error:#}"
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(
        query(&db, &cancelled, QUERY_TIMEOUT, |db| {
            Ok(db.query_row("SELECT 42", [], |row| row.get::<_, i64>(0))?)
        })
        .unwrap(),
        42
    );
}

#[test]
fn access_probes_and_zero_generation_batches_have_distinct_results() {
    let root =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let (events, results) = sync_channel(1);
    let mut worker = Worker::start_at(events, root.path());
    let receive = || results.recv_timeout(Duration::from_secs(2)).unwrap();
    worker.submit(Job::Access).unwrap();
    assert!(matches!(receive(), Event::Favicons(Loaded::Access(false))));
    let cache = root.path().join("Library/Safari/Favicon Cache");
    std::fs::create_dir_all(&cache).unwrap();
    Connection::open(cache.join("favicons.db")).unwrap();
    worker.submit(Job::Access).unwrap();
    assert!(matches!(receive(), Event::Favicons(Loaded::Access(true))));
    worker
        .submit(Job::Icons(Request {
            generation: SessionGeneration::INITIAL,
            windows: vec![],
        }))
        .unwrap();
    assert!(matches!(receive(), Event::Favicons(Loaded::Icons(_))));
}

#[test]
fn cancelled_cache_queries_release_the_worker_for_new_sessions() {
    let (events, results) = sync_channel(2);
    let (started, start) = sync_channel(1);
    let mut worker = Worker::start_with_load(
        events,
        firefox::Cache::new(PathBuf::new()),
        move |job, _, cancelled| match job {
            Job::Access => Some(Loaded::Access(true)),
            Job::Icons(_) => {
                let db = Connection::open_in_memory().unwrap();
                let error = query(&db, cancelled, BATCH_TIMEOUT, |db| {
                    started.send(()).unwrap();
                    expensive_query(db)
                })
                .unwrap_err();
                assert!(error.to_string().contains("cancelled"));
                None
            }
        },
    );
    worker
        .submit(Job::Icons(Request {
            generation: SessionGeneration::INITIAL,
            windows: vec![],
        }))
        .unwrap();
    start.recv_timeout(BATCH_TIMEOUT).unwrap();
    worker.cancel_batch();
    assert!(matches!(
        results.recv_timeout(BATCH_TIMEOUT),
        Ok(Event::Favicons(Loaded::Cancelled))
    ));
    worker.submit(Job::Access).unwrap();
    assert!(matches!(
        results.recv_timeout(BATCH_TIMEOUT),
        Ok(Event::Favicons(Loaded::Access(true)))
    ));
}

#[test]
fn dropping_worker_cancels_active_query_and_discards_queued_batches() {
    let (events, results) = sync_channel(8);
    let (started, start) = sync_channel(1);
    let (finished, finish) = sync_channel(1);
    let mut worker = Worker::start_with_load(
        events,
        firefox::Cache::new(PathBuf::new()),
        move |_, _, cancelled| {
            let db = Connection::open_in_memory().unwrap();
            let result = query(&db, cancelled, Duration::from_secs(2), |db| {
                started.send(()).unwrap();
                expensive_query(db)
            });
            finished
                .send(result.map_err(|error| error.to_string()))
                .unwrap();
            None
        },
    );
    let request = Request {
        generation: SessionGeneration::INITIAL,
        windows: vec![],
    };
    worker.submit(Job::Icons(request.clone())).unwrap();
    start.recv_timeout(Duration::from_secs(2)).unwrap();
    worker.submit(Job::Icons(request)).unwrap();
    let begin = Instant::now();
    drop(worker);
    assert!(begin.elapsed() < Duration::from_secs(1));
    let error = finish
        .recv_timeout(Duration::from_secs(1))
        .unwrap()
        .unwrap_err();
    assert!(error.contains("cancelled"), "{error}");
    assert!(
        start.try_recv().is_err(),
        "Queued batch ran after cancellation"
    );
    assert!(
        results.try_recv().is_err(),
        "Cancelled results were delivered"
    );
}

#[test]
fn diagnostics_remember_transitions_across_batches_and_bound_history() {
    let first = WindowKey { pid: 10, id: 20 };
    let second = WindowKey { pid: 10, id: 21 };
    let mut diagnostics = Diagnostics::default();
    assert!(diagnostics.changed(None, "Cache available"));
    assert!(diagnostics.changed(Some(first), "No cached favicon"));
    assert!(diagnostics.changed(Some(second), "No cached favicon"));
    assert!(!diagnostics.changed(None, "Cache available"));
    assert!(!diagnostics.changed(Some(first), "No cached favicon"));
    assert!(diagnostics.changed(Some(first), "Lookup failed: interrupted"));
    assert!(!diagnostics.changed(Some(first), "Lookup failed: interrupted"));
    assert!(diagnostics.changed(Some(first), "Lookup failed: missing table"));
    assert!(diagnostics.changed(Some(first), "Safari page favicon"));
    assert!(diagnostics.changed(None, "Cache unavailable"));
    assert!(!diagnostics.changed(None, "Cache unavailable"));
    assert!(diagnostics.changed(None, "Cache available"));
    for id in 30..30 + BATCH_CAPACITY as u32 {
        diagnostics.changed(Some(WindowKey { id, ..first }), "Loaded");
    }
    assert!(!diagnostics.changed(Some(first), "Safari page favicon"));
    assert!(!diagnostics.changed(Some(second), "No cached favicon"));
    for id in 100..1200 {
        diagnostics.changed(Some(WindowKey { id, ..first }), "Loaded");
    }
    assert!(diagnostics.changed(Some(second), "No cached favicon"));
    assert!(!diagnostics.changed(None, "Cache available"));
}

#[test]
fn exhausted_batch_returns_only_attempted_icons_and_failures() {
    let root =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let windows = (1..=3)
        .map(|id| WindowRequest {
            key: WindowKey { pid: 1, id },
            browser: if id == 1 {
                Browser::Safari
            } else {
                Browser::Firefox
            },
            page_id: PageId::new(id.into()),
            url: Some("https://example.test/page".into()),
            url_pending: false,
        })
        .collect();
    let mut now = Instant::now();
    let mut diagnostics = Diagnostics::default();
    let batch = load_with_clock(
        Request {
            generation: SessionGeneration::INITIAL,
            windows,
        },
        root.path(),
        &mut firefox::Cache::new(root.path().to_owned()),
        &Arc::new(AtomicBool::new(false)),
        &mut diagnostics,
        || {
            let start = now;
            now += BATCH_TIMEOUT;
            start
        },
    )
    .unwrap();
    assert_eq!(batch.request.windows.len(), 3);
    assert_eq!(batch.icons.len(), 1);
    assert_eq!(batch.icons[0].window_id, 1);
    assert_eq!(
        batch.retry,
        HashMap::from([(batch.request.windows[0].key, RetryReason::Access)])
    );
    assert!(
        !diagnostics
            .statuses
            .contains_key(&Some(batch.request.windows[1].key))
    );
}

#[test]
fn safari_distinguishes_access_errors_misses_and_transient_reads() {
    let root =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let mut firefox = firefox::Cache::new(root.path().to_owned());
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut diagnostics = Diagnostics::default();
    let request = Request {
        generation: SessionGeneration::INITIAL,
        windows: vec![WindowRequest {
            key: WindowKey { pid: 1, id: 10 },
            browser: Browser::Safari,
            page_id: PageId::new(1),
            url: Some("https://example.test/page".into()),
            url_pending: false,
        }],
    };
    let mut read = || {
        load(
            request.clone(),
            root.path(),
            &mut firefox,
            &cancelled,
            &mut diagnostics,
        )
        .unwrap()
    };
    let unavailable = read();
    assert_eq!(
        unavailable.retry[&request.windows[0].key],
        RetryReason::Access
    );
    let db = Connection::open(root.path().join("favicons.db")).unwrap();
    let incompatible = read();
    assert_eq!(
        incompatible.retry[&request.windows[0].key],
        RetryReason::Read
    );
    assert!(incompatible.icons[0].status.contains("unavailable"));
    db.execute_batch("CREATE TABLE page_url (url TEXT, uuid TEXT);")
        .unwrap();
    let missing = read();
    assert_eq!(missing.retry[&request.windows[0].key], RetryReason::Missing);
    assert!(missing.icons[0].status.contains("No cached favicon"));
    db.execute_batch("INSERT INTO page_url VALUES ('https://example.test/page', 'abc');")
        .unwrap();
    let missing_file = read();
    assert_eq!(
        missing_file.retry[&request.windows[0].key],
        RetryReason::Read
    );
    assert!(
        missing_file.icons[0]
            .status
            .contains("Cannot read Safari favicon file")
    );
    std::fs::create_dir(root.path().join("favicons")).unwrap();
    let path = root
        .path()
        .join("favicons/900150983CD24FB0D6963F7D28E17F72");
    std::fs::write(&path, [1, 2, 3]).unwrap();
    let recovered = read();
    assert!(recovered.retry.is_empty());
    assert_eq!(recovered.icons[0].data.as_deref(), Some("AQID"));
    std::fs::remove_file(&path).unwrap();
    let encoded = serde_json::to_value(&recovered.icons[0]).unwrap();
    assert_eq!(encoded["data"], "AQID");
    assert!(encoded.get("path").is_none());
    assert!(read().retry.contains_key(&request.windows[0].key));
    std::fs::write(&path, [4, 5, 6]).unwrap();
    assert_eq!(read().icons[0].data.as_deref(), Some("BAUG"));
    for result in [incompatible, missing, missing_file, recovered] {
        assert_eq!(result.icons[0].page_id, unavailable.icons[0].page_id);
    }
}

#[test]
fn missing_and_unsupported_urls_do_not_retry_unavailable_caches() {
    let root =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let windows = [
        None,
        Some("about:blank"),
        Some("file:///local"),
        Some("https://"),
    ]
    .into_iter()
    .zip(1..)
    .map(|(url, id)| WindowRequest {
        key: WindowKey { pid: 1, id },
        browser: if id % 2 == 0 {
            Browser::Safari
        } else {
            Browser::Firefox
        },
        page_id: None,
        url: url.map(String::from),
        url_pending: false,
    })
    .collect();
    let result = load(
        Request {
            generation: SessionGeneration::INITIAL,
            windows,
        },
        root.path(),
        &mut firefox::Cache::new(root.path().to_owned()),
        &Arc::new(AtomicBool::new(false)),
        &mut Diagnostics::default(),
    )
    .unwrap();
    assert!(result.retry.is_empty());
    assert!(result.icons[0].status.contains("Accessibility"));
    assert!(
        result.icons[1..]
            .iter()
            .all(|icon| icon.status.contains("No cached favicon"))
    );
}

#[test]
fn safari_icon_reads_are_size_bounded_and_cancellable() {
    let root =
        tempfile::tempdir_in(std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY").unwrap()).unwrap();
    let path = root.path().join("icon");
    let stop = AtomicBool::new(false);
    for size in [0, MAXIMUM_ICON_BYTES, MAXIMUM_ICON_BYTES + 1] {
        std::fs::write(&path, vec![7; size]).unwrap();
        let result = read_icon(&path, &stop);
        if size == MAXIMUM_ICON_BYTES {
            assert_eq!(result.unwrap(), vec![7; size]);
        } else {
            assert!(result.unwrap_err().to_string().contains("image size limit"));
        }
    }
    std::fs::write(&path, [1, 2, 3]).unwrap();
    stop.store(true, Ordering::Relaxed);
    assert!(
        read_icon(&path, &stop)
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
    stop.store(false, Ordering::Relaxed);
    assert!(
        read_icon(root.path(), &stop)
            .unwrap_err()
            .to_string()
            .contains("regular file")
    );
}

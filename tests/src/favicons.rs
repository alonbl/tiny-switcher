use super::*;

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
fn dropping_worker_cancels_active_query_and_discards_queued_batches() {
    let (events, results) = sync_channel(8);
    let (started, start) = sync_channel(1);
    let (finished, finish) = sync_channel(1);
    let worker = Worker::start_with_load(events, move |_, cancelled| {
        let db = Connection::open_in_memory().unwrap();
        let result = query(&db, cancelled, Duration::from_secs(2), |db| {
            started.send(()).unwrap();
            expensive_query(db)
        });
        finished
            .send(result.map_err(|error| error.to_string()))
            .unwrap();
        None
    });
    let request = Request {
        generation: 1,
        windows: vec![],
    };
    assert!(worker.submit(request.clone()).unwrap());
    start.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(worker.submit(request).unwrap());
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
fn diagnostics_report_transitions_and_prune_retired_windows() {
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
    diagnostics.retain_windows(&Request {
        generation: 2,
        windows: vec![WindowRequest {
            key: first,
            browser: Browser::Safari,
            url: None,
            url_pending: true,
        }],
    });
    assert!(!diagnostics.changed(Some(first), "Safari page favicon"));
    assert!(diagnostics.changed(Some(second), "No cached favicon"));
    assert!(!diagnostics.changed(None, "Cache available"));
}

use super::*;
use crate::model::{PageId, SessionGeneration};

fn deadline() -> Instant {
    Instant::now() + super::super::BATCH_TIMEOUT
}

#[test]
fn expired_batch_does_not_start_another_profile_lookup() {
    let (root, _db) = fixture();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().into());
    cache.refresh(&stop, deadline()).unwrap();
    let result = cache.lookup("https://example.test/page", &stop, Instant::now());
    assert!(
        result
            .err()
            .unwrap()
            .to_string()
            .contains("batch timed out")
    );
}

fn fixture() -> (TempDir, Connection) {
    let root = crate::process_fixture::test_directory();
    let profile = root.path().join("Profiles/default");
    fs::create_dir_all(&profile).unwrap();
    fs::write(
        root.path().join("profiles.ini"),
        "[Profile0]\nPath=Profiles/default\nIsRelative=1\n",
    )
    .unwrap();
    let db = Connection::open(profile.join("favicons.sqlite")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA locking_mode=EXCLUSIVE;
         CREATE TABLE moz_pages_w_icons (id INTEGER PRIMARY KEY, page_url TEXT);
         CREATE TABLE moz_icons (id INTEGER PRIMARY KEY, width INTEGER, data BLOB,
                                 icon_url TEXT, root INTEGER DEFAULT 0);
         CREATE TABLE moz_icons_to_pages (page_id INTEGER, icon_id INTEGER);
         INSERT INTO moz_pages_w_icons VALUES (1, 'https://example.test/page');
         INSERT INTO moz_icons (id, width, data) VALUES (1, 32, x'010203');
         INSERT INTO moz_icons_to_pages VALUES (1, 1);",
    )
    .unwrap();
    (root, db)
}

#[test]
fn locked_wal_snapshot_reads_committed_icons_and_refreshes_without_touching_firefox() {
    let (root, db) = fixture();
    let database = root.path().join("Profiles/default/favicons.sqlite");
    let wal = database.with_extension("sqlite-wal");
    let original = (fs::read(&database).unwrap(), fs::read(&wal).unwrap());
    let blocked = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    blocked.busy_timeout(std::time::Duration::ZERO).unwrap();
    assert!(
        blocked
            .query_row("SELECT count(*) FROM moz_icons", [], |row| row
                .get::<_, i32>(0))
            .is_err()
    );
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().to_owned());
    cache.refresh(&stop, deadline()).unwrap();
    let icon = cache
        .lookup("https://example.test/page#part", &stop, deadline())
        .unwrap()
        .unwrap();
    assert!(!icon.site_icon);
    assert_eq!(icon.data, [1, 2, 3]);
    assert_eq!(
        original,
        (fs::read(&database).unwrap(), fs::read(&wal).unwrap())
    );
    let snapshot_path = cache
        .snapshot
        .as_ref()
        .unwrap()
        ._directory
        .path()
        .to_owned();
    assert_eq!(
        fs::metadata(&snapshot_path).unwrap().permissions().mode() & 0o777,
        0o700
    );
    cache.refresh(&stop, deadline()).unwrap();
    assert_eq!(
        snapshot_path,
        cache.snapshot.as_ref().unwrap()._directory.path()
    );
    db.execute("UPDATE moz_icons SET data=x'040506' WHERE id=1", [])
        .unwrap();
    cache.refresh(&stop, deadline()).unwrap();
    let changed = cache
        .lookup("https://example.test/page", &stop, deadline())
        .unwrap()
        .unwrap();
    assert_eq!(changed.data, [4, 5, 6]);
    assert!(!snapshot_path.exists());
    let directory = cache
        .snapshot
        .as_ref()
        .unwrap()
        ._directory
        .path()
        .to_owned();
    drop(cache);
    assert!(!directory.exists());
}

#[test]
fn idle_snapshot_expires_and_worker_exit_releases_a_fresh_snapshot() {
    let (root, _db) = fixture();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().to_owned());
    cache.refresh(&stop, deadline()).unwrap();
    let snapshot = cache.snapshot.as_ref().unwrap();
    let path = snapshot._directory.path().to_owned();
    let expires = snapshot.expires;
    let remaining = Duration::from_millis(1);
    assert_eq!(cache.idle_timeout(expires - remaining), Some(remaining));
    assert!(path.exists());
    assert_eq!(cache.idle_timeout(expires), None);
    assert!(!path.exists());
    cache.refresh(&stop, deadline()).unwrap();
    let fresh = cache
        .snapshot
        .as_ref()
        .unwrap()
        ._directory
        .path()
        .to_owned();
    let (events, _results) = std::sync::mpsc::sync_channel(1);
    let worker = super::super::Worker::start_with_load(events, cache, |_, _, _| unreachable!());
    drop(worker);
    assert!(!fresh.exists());
}

#[test]
fn failed_profile_releases_snapshot_capacity_before_the_next_copy() {
    let (missing, db) = fixture();
    let mut sources = profiles(missing.path()).unwrap();
    drop(db);
    drop(missing);
    sources.files[0].database.bytes = MAXIMUM_SNAPSHOT_BYTES;
    sources.files[0].wal = None;
    let (healthy, _db) = fixture();
    sources
        .files
        .extend(profiles(healthy.path()).unwrap().files);
    let stop = Arc::new(AtomicBool::new(false));
    let snapshot = Snapshot::read(sources, &stop, deadline()).unwrap();
    assert!(snapshot.failure.is_some());
    assert_eq!(fs::read_dir(snapshot._directory.path()).unwrap().count(), 1);
    assert!(matches!(
        lookup(
            &snapshot.databases[0],
            "https://example.test/page",
            Match::Page
        )
        .unwrap(),
        Some(Raster::Usable(_))
    ));
}

#[test]
fn expired_first_profile_share_leaves_time_for_the_next_profile() {
    let (root, _db) = fixture();
    let stop = Arc::new(AtomicBool::new(false));
    let mut sources = profiles(root.path()).unwrap();
    let (other, _other_db) = fixture();
    sources.files.extend(profiles(other.path()).unwrap().files);
    // The first half of the snapshot budget has elapsed, without sleeping.
    let midpoint = Instant::now();
    let half = Duration::from_secs(1);
    let mut starts = [midpoint - half, midpoint].into_iter();
    let snapshot =
        Snapshot::read_until(sources, &stop, midpoint + half, || starts.next().unwrap()).unwrap();
    assert!(snapshot.failure.unwrap().contains("timed out"));
    assert_eq!(snapshot.databases.len(), 1);
    assert!(matches!(
        lookup(
            &snapshot.databases[0],
            "https://example.test/page",
            Match::Page
        )
        .unwrap(),
        Some(Raster::Usable(_))
    ));
}

#[test]
fn snapshot_timeout_preserves_completed_profiles_and_retries_missing_ones() {
    let (root, _db) = fixture();
    let stop = Arc::new(AtomicBool::new(false));
    let mut sources = profiles(root.path()).unwrap();
    sources.files.push(
        Source::read(sources.files[0].path.clone())
            .unwrap()
            .unwrap(),
    );
    let end = deadline();
    let mut times = [Instant::now(), end].into_iter();
    let snapshot = Snapshot::read_until(sources, &stop, end, || times.next().unwrap()).unwrap();
    let mut cache = Cache::new(root.path().into());
    cache.snapshot = Some(snapshot);
    let exact = cache
        .lookup("https://example.test/page", &stop, deadline())
        .unwrap()
        .unwrap();
    assert_eq!(exact.data, [1, 2, 3]);
    assert!(!exact.retry);
    let fallback = cache
        .lookup("https://example.test/other", &stop, deadline())
        .unwrap()
        .unwrap();
    assert!(fallback.retry);
    assert!(
        cache
            .lookup("https://other.test/", &stop, deadline())
            .is_err()
    );
}

#[test]
fn slow_profile_query_does_not_hide_a_later_exact_match() {
    let (root, _db) = fixture();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().into());
    cache.refresh(&stop, deadline()).unwrap();
    let slow = Connection::open_in_memory().unwrap();
    slow.execute_batch(
        "CREATE VIEW moz_pages_w_icons AS
           WITH RECURSIVE pages(id) AS (
             VALUES(1) UNION ALL SELECT id + 1 FROM pages WHERE id < 100000000
           ) SELECT id, 'https://example.test/page' AS page_url FROM pages;
         CREATE TABLE moz_icons (id INTEGER PRIMARY KEY, width INTEGER, data BLOB);
         CREATE TABLE moz_icons_to_pages (page_id INTEGER, icon_id INTEGER);
         INSERT INTO moz_icons VALUES (1, 32, x'04');
         INSERT INTO moz_icons_to_pages VALUES (1, 1);",
    )
    .unwrap();
    cache.snapshot.as_mut().unwrap().databases.insert(0, slow);
    let icon = cache
        .lookup("https://example.test/page", &stop, deadline())
        .unwrap()
        .unwrap();
    assert_eq!(icon.data, [1, 2, 3]);
    assert!(!icon.retry);
}

#[test]
fn broken_profiles_do_not_hide_healthy_icons_or_turn_read_errors_into_misses() {
    let (root, _db) = fixture();
    let broken = root.path().join("Profiles/broken");
    fs::create_dir(&broken).unwrap();
    let database = broken.join("favicons.sqlite");
    fs::write(root.path().join("profiles.ini"),
        "[Profile0]\nPath=Profiles/broken\nIsRelative=1\n[Profile1]\nPath=Profiles/default\nIsRelative=1\n").unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().into());
    for contents in [b"corrupt".as_slice(), b""] {
        fs::write(&database, contents).unwrap();
        cache.refresh(&stop, deadline()).unwrap();
        let exact = cache
            .lookup("https://example.test/page", &stop, deadline())
            .unwrap()
            .unwrap();
        assert_eq!(exact.data, [1, 2, 3]);
        assert!(!exact.site_icon && !exact.retry);
        let fallback = cache
            .lookup("https://example.test/other", &stop, deadline())
            .unwrap()
            .unwrap();
        assert!(fallback.site_icon && fallback.retry);
        assert!(
            cache
                .lookup("https://other.test/", &stop, deadline())
                .is_err()
        );
    }
    fs::remove_file(database).unwrap();
    cache.refresh(&stop, deadline()).unwrap();
    assert!(
        cache
            .lookup("https://other.test/", &stop, deadline())
            .unwrap()
            .is_none()
    );
}

#[test]
fn exact_icons_across_profiles_precede_same_origin_fallback() {
    let (root, db) = fixture();
    let other = crate::process_fixture::test_directory();
    let other_db = Connection::open(other.path().join("favicons.sqlite")).unwrap();
    other_db
        .execute_batch(
            "CREATE TABLE moz_pages_w_icons (id INTEGER PRIMARY KEY, page_url TEXT);
         CREATE TABLE moz_icons (id INTEGER PRIMARY KEY, width INTEGER, data BLOB,
                                 icon_url TEXT, root INTEGER DEFAULT 0);
         CREATE TABLE moz_icons_to_pages (page_id INTEGER, icon_id INTEGER);
         INSERT INTO moz_pages_w_icons VALUES (1, 'https://example.test/exact');
         INSERT INTO moz_icons (id, width, data) VALUES (1, 32, x'040506');
         INSERT INTO moz_icons_to_pages VALUES (1, 1);",
        )
        .unwrap();
    fs::write(
        root.path().join("profiles.ini"),
        format!(
            "[InstallABC]\nDefault=ignored\n[Profile0]\nPath=Profiles/default\nIsRelative=1\n\
         [Profile1]\nPath={}\nIsRelative=0\n",
            other.path().display()
        ),
    )
    .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().to_owned());
    cache.refresh(&stop, deadline()).unwrap();
    let exact = cache
        .lookup("https://example.test/exact", &stop, deadline())
        .unwrap()
        .unwrap();
    assert!(!exact.site_icon);
    assert_eq!(exact.data, [4, 5, 6]);
    let site = cache
        .lookup("https://example.test/unknown", &stop, deadline())
        .unwrap()
        .unwrap();
    assert!(site.site_icon);
    for unrelated in [
        "https://example.test.evil/",
        "http://example.test/",
        "https://example.test:8443/",
        "https://example.test@other.test/",
        "https://exa_ple.test/",
        "file:///private/file",
    ] {
        assert!(
            cache
                .lookup(unrelated, &stop, deadline())
                .unwrap()
                .is_none()
        );
    }
    drop(db);
}

#[test]
fn oversized_raster_icons_fail_and_svg_is_not_sent_to_the_raster_decoder() {
    let (root, db) = fixture();
    db.execute(
        "UPDATE moz_icons SET data=zeroblob(?1)",
        [i64::try_from(MAXIMUM_ICON_BYTES + 1).unwrap()],
    )
    .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().into());
    cache.refresh(&stop, deadline()).unwrap();
    assert!(
        cache
            .lookup("https://example.test/page", &stop, deadline())
            .is_err()
    );
    db.execute("UPDATE moz_icons SET width=65535", []).unwrap();
    assert!(
        lookup(&db, "https://example.test/page", Match::Page)
            .unwrap()
            .is_none()
    );
    db.execute(
        "INSERT INTO moz_icons (id, width, data) VALUES (2, 16, x'0102')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO moz_icons_to_pages VALUES (1, 2)", [])
        .unwrap();
    for width in [65535, 256] {
        db.execute("UPDATE moz_icons SET width=?1 WHERE id=1", [width])
            .unwrap();
        cache.refresh(&stop, deadline()).unwrap();
        let icon = cache
            .lookup("https://example.test/page", &stop, deadline())
            .unwrap()
            .unwrap();
        assert_eq!(icon.data, [1, 2]);
        assert!(!icon.site_icon);
    }
    db.execute_batch(
        "DELETE FROM moz_icons_to_pages WHERE icon_id=2;
        UPDATE moz_icons SET root=1, icon_url='https://example.test/favicon.ico' WHERE id=2;",
    )
    .unwrap();
    cache.refresh(&stop, deadline()).unwrap();
    let icon = cache
        .lookup("https://example.test/page", &stop, deadline())
        .unwrap()
        .unwrap();
    assert_eq!(icon.data, [1, 2]);
    assert!(icon.site_icon);
}

#[test]
fn cancelled_snapshot_and_invalid_registry_fail_explicitly() {
    let (root, _db) = fixture();
    let mut cache = Cache::new(root.path().to_owned());
    let stop = Arc::new(AtomicBool::new(true));
    assert!(
        cache
            .refresh(&stop, deadline())
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
    assert!(cache.snapshot.is_none());
    fs::write(
        root.path().join("profiles.ini"),
        "[Profile0]\nPath=Profiles/default\nIsRelative=bad\n",
    )
    .unwrap();
    assert!(
        profiles(root.path())
            .unwrap_err()
            .to_string()
            .contains("IsRelative")
    );
}

#[test]
fn changed_cache_is_rejected_instead_of_publishing_a_mixed_snapshot() {
    let (root, db) = fixture();
    let captured = profiles(root.path()).unwrap();
    db.execute("UPDATE moz_icons SET data=x'070809'", [])
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let error = Snapshot::read(captured, &stop, deadline())
        .err()
        .expect("Changed cache was accepted");
    assert!(error.to_string().contains("changed"), "{error:#}");
}

fn safari_fixture(root: &Path, data: &[u8]) {
    let safari = Connection::open(root.join("favicons.db")).unwrap();
    safari
        .execute_batch(
            "CREATE TABLE page_url (url TEXT, uuid TEXT);
         INSERT INTO page_url VALUES ('https://example.test/page', 'abc');",
        )
        .unwrap();
    fs::create_dir(root.join("favicons")).unwrap();
    fs::write(root.join("favicons/900150983CD24FB0D6963F7D28E17F72"), data).unwrap();
}

#[test]
fn mixed_browser_batches_distinguish_firefox_read_errors_from_misses() {
    use super::super::RetryReason;
    use super::super::{Browser, Diagnostics, Request, WindowRequest, load};
    use crate::model::WindowKey;
    let (root, db) = fixture();
    safari_fixture(root.path(), &[7, 8, 9]);
    let request = Request {
        generation: SessionGeneration::INITIAL,
        windows: vec![
            WindowRequest {
                key: WindowKey { pid: 1, id: 10 },
                browser: Browser::Safari,
                page_id: PageId::new(1),
                url: Some("https://example.test/page".into()),
                url_pending: false,
            },
            WindowRequest {
                key: WindowKey { pid: 2, id: 20 },
                browser: Browser::Firefox,
                page_id: PageId::new(1),
                url: Some("https://example.test/page".into()),
                url_pending: false,
            },
        ],
    };
    let mut cache = Cache::new(root.path().to_owned());
    let stop = Arc::new(AtomicBool::new(false));
    let mut diagnostics = Diagnostics::default();
    let result = load(
        request.clone(),
        root.path(),
        &mut cache,
        &stop,
        &mut diagnostics,
    )
    .unwrap();
    assert!(result.retry.is_empty());
    assert_eq!(result.icons[0].status, "Safari page favicon");
    assert_eq!(result.icons[1].status, "Firefox page favicon");
    assert_eq!(result.icons[0].data.as_deref(), Some("BwgJ"));
    assert_eq!(result.icons[1].data.as_deref(), Some("AQID"));
    let mut pending = request.clone();
    pending.generation = SessionGeneration::fixture(2);
    pending.windows[1].url_pending = true;
    let retained = load(pending, root.path(), &mut cache, &stop, &mut diagnostics).unwrap();
    assert_eq!(retained.icons[1].data, result.icons[1].data);
    assert!(retained.icons[1].status.contains("cached page URL"));
    db.execute("DELETE FROM moz_icons", []).unwrap();
    let missing = load(
        request.clone(),
        root.path(),
        &mut cache,
        &stop,
        &mut diagnostics,
    )
    .unwrap();
    assert_eq!(missing.retry[&request.windows[1].key], RetryReason::Missing);
    assert!(missing.icons[1].data.is_none());
    assert_eq!(missing.icons[0].data.as_deref(), Some("BwgJ"));
    let registry = root.path().join("profiles.ini");
    let profiles = fs::read(&registry).unwrap();
    fs::remove_file(&registry).unwrap();
    let unavailable = load(
        request.clone(),
        root.path(),
        &mut cache,
        &stop,
        &mut diagnostics,
    )
    .unwrap();
    assert_eq!(
        unavailable.retry,
        std::collections::HashMap::from([(request.windows[1].key, RetryReason::Read)])
    );
    fs::write(registry, profiles).unwrap();
    db.execute(
        "INSERT INTO moz_icons (id, width, data) VALUES (1, 32, x'040506')",
        [],
    )
    .unwrap();
    let recovered = load(request, root.path(), &mut cache, &stop, &mut diagnostics).unwrap();
    assert!(recovered.retry.is_empty());
    assert_eq!(recovered.icons[1].data.as_deref(), Some("BAUG"));
}

#[test]
fn mixed_browser_image_batches_share_one_memory_budget() {
    use super::super::{Browser, Diagnostics, Request, WindowRequest, load};
    use crate::model::WindowKey;
    let (root, db) = fixture();
    safari_fixture(root.path(), &vec![7; MAXIMUM_ICON_BYTES]);
    db.execute(
        "UPDATE moz_icons SET data=zeroblob(?1)",
        [i64::try_from(MAXIMUM_ICON_BYTES).unwrap()],
    )
    .unwrap();
    let request = Request {
        generation: SessionGeneration::INITIAL,
        windows: (1..=65)
            .map(|id| WindowRequest {
                key: WindowKey { pid: 1, id },
                browser: if id % 2 == 0 {
                    Browser::Firefox
                } else {
                    Browser::Safari
                },
                page_id: PageId::new(1),
                url: Some("https://example.test/page".into()),
                url_pending: false,
            })
            .collect(),
    };
    let mut cache = Cache::new(root.path().to_owned());
    let result = load(
        request,
        root.path(),
        &mut cache,
        &Arc::new(AtomicBool::new(false)),
        &mut Diagnostics::default(),
    )
    .unwrap();
    assert!(result.icons[..64].iter().all(|icon| icon.data.is_some()));
    assert!(result.icons[64].data.is_none());
    assert!(result.icons[64].status.contains("image memory limit"));
    assert!(result.retry.contains_key(&WindowKey { pid: 1, id: 65 }));
}

#[test]
fn unassociated_root_icons_keep_exact_page_and_origin_boundaries() {
    let (root, db) = fixture();
    db.execute(
        "INSERT INTO moz_icons VALUES (2, 192, x'040506', 'https://example.test/favicon.ico', 1)",
        [],
    )
    .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let mut cache = Cache::new(root.path().to_owned());
    cache.refresh(&stop, deadline()).unwrap();
    let exact = cache
        .lookup("https://example.test/page", &stop, deadline())
        .unwrap()
        .unwrap();
    assert!(!exact.site_icon);
    assert_eq!(exact.data, [1, 2, 3]);
    let site = cache
        .lookup("https://example.test/another", &stop, deadline())
        .unwrap()
        .unwrap();
    assert!(site.site_icon);
    assert_eq!(site.data, [4, 5, 6]);
    for unrelated in [
        "http://example.test/",
        "https://example.test:8443/",
        "https://example.test.evil/",
    ] {
        assert!(
            cache
                .lookup(unrelated, &stop, deadline())
                .unwrap()
                .is_none()
        );
    }
}

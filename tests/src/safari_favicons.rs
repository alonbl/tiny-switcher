use super::super::BATCH_TIMEOUT;
use super::*;
use std::sync::atomic::Ordering;
fn lookup(db: &Connection, root: &Path, raw: &str) -> Result<Option<CachedIcon>> {
    lookup_with(db, root, raw, |icon, _| Ok(icon))
}

#[test]
fn unusable_safari_page_files_allow_site_icons_without_losing_retries() {
    let root = crate::process_fixture::test_directory();
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE page_url (url TEXT, uuid TEXT);
      INSERT INTO page_url VALUES ('https://example.test/page','abc'), ('https://example.test/','def');").unwrap();
    let dir = root.path().join("favicons");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(format!("{:X}", md5::compute(b"def"))), [2]).unwrap();
    let path = dir.join(format!("{:X}", md5::compute(b"abc")));
    let stop = Arc::new(AtomicBool::new(false));
    let mut read = || {
        icon(
            &mut db,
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

#[test]
fn safari_icon_reads_are_size_bounded_and_cancellable() {
    let root = crate::process_fixture::test_directory();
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

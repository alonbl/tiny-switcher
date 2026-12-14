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

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use url::Url;

use crate::{Event, STOP, model::WindowKey};

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub generation: u64,
    pub windows: Vec<(WindowKey, Option<String>)>,
}

#[derive(Serialize)]
pub struct Icon {
    pub pid: i32,
    pub window_id: u32,
    pub path: Option<PathBuf>,
    pub status: String,
}

pub struct Loaded {
    pub request: Request,
    pub icons: Vec<Icon>,
    pub cache_available: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct CachedIcon {
    path: PathBuf,
    site_icon: bool,
}

fn lookup(db: &Connection, root: &Path, raw: &str) -> Result<Option<CachedIcon>> {
    let url = raw.split('#').next().unwrap_or_default();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Ok(None);
    }
    let mut query = db.prepare_cached("SELECT uuid FROM page_url WHERE url = ?1 LIMIT 1")?;
    let mut uuid: Option<String> = query.query_row([raw], |row| row.get(0)).optional()?;
    if uuid.is_none() && raw != url {
        uuid = query.query_row([url], |row| row.get(0)).optional()?;
    }
    if uuid.is_none()
        && !url.contains('?')
        && let Some(without_slash) = url.strip_suffix('/')
    {
        uuid = query
            .query_row([without_slash], |row| row.get(0))
            .optional()?;
    }
    let site_icon = uuid.is_none();
    if site_icon {
        let parsed = Url::parse(url).context("Invalid Safari page URL")?;
        let origin = parsed.origin().ascii_serialization();
        let root_url = format!("{origin}/");
        for candidate in [&root_url, &origin] {
            uuid = query.query_row([candidate], |row| row.get(0)).optional()?;
            if uuid.is_some() {
                break;
            }
        }
        if uuid.is_none() {
            let pattern = format!(
                "{}%",
                root_url
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            );
            // Prefer the site's shared icon over a one-off page or unread-count icon.
            uuid = db
                .query_row(
                    "SELECT uuid FROM page_url WHERE url LIKE ?1 ESCAPE '\\'
                     GROUP BY uuid ORDER BY COUNT(*) DESC, uuid LIMIT 1",
                    [pattern],
                    |row| row.get(0),
                )
                .optional()?;
        }
    }
    let Some(uuid) = uuid else { return Ok(None) };
    ensure!(
        !uuid.is_empty() && uuid.len() <= 1024,
        "Invalid Safari favicon identifier"
    );
    let name = format!("{:X}", md5::compute(uuid.as_bytes()));
    Ok(Some(CachedIcon {
        path: root.join("favicons").join(name),
        site_icon,
    }))
}

fn load(request: Request, root: &Path) -> Loaded {
    let database = (|| -> Result<Connection> {
        let db =
            Connection::open_with_flags(root.join("favicons.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("Cannot read Safari favicon cache; check Full Disk Access")?;
        db.busy_timeout(Duration::from_millis(20))?;
        db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?;
        Ok(db)
    })();
    if let Err(error) = &database {
        eprintln!("tiny-switcher: Safari favicons: {error:#}");
    }
    let icons = request.windows.iter().map(|(key, url)| {
        let (path, status) = match (url, &database) {
            (None, _) => (None, "Safari page URL not yet available; retrying through Accessibility".into()),
            (Some(_), Err(_)) => (None,
                "Safari favicon cache unavailable; check Full Disk Access and restart tiny-switcher".into()),
            (Some(url), Ok(db)) => match lookup(db, root, url) {
                Ok(Some(icon)) => (Some(icon.path), if icon.site_icon {
                    "Safari cached site icon (exact page unavailable)"
                } else {
                    "Safari page favicon"
                }.into()),
                Ok(None) => (None, "No cached favicon for this Safari page or site".into()),
                Err(error) => {
                    eprintln!("tiny-switcher: Safari favicon lookup: {error:#}");
                    (None, "Safari favicon lookup failed; see diagnostic log".into())
                }
            },
        };
        eprintln!(
            "tiny-switcher: Safari favicon {}/{}: {status}",
            key.pid, key.id
        );
        Icon { pid: key.pid, window_id: key.id, path, status }
    }).collect();
    Loaded {
        request,
        icons,
        cache_available: database.is_ok(),
    }
}

pub struct Worker {
    requests: Option<SyncSender<Request>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(events: SyncSender<Event>) -> Result<Self> {
        let root = PathBuf::from(std::env::var_os("HOME").context("HOME is missing")?)
            .join("Library/Safari/Favicon Cache");
        let (requests, receiver) = sync_channel(1);
        let thread = std::thread::spawn(move || {
            for request in receiver {
                if STOP.load(Ordering::Relaxed) {
                    break;
                }
                let loaded = load(request, &root);
                if events.try_send(Event::Favicons(loaded)).is_err() {
                    eprintln!("tiny-switcher: favicon result queue full or closed; stopping");
                    STOP.store(true, Ordering::Relaxed);
                    break;
                }
            }
        });
        Ok(Self {
            requests: Some(requests),
            thread: Some(thread),
        })
    }

    pub fn submit(&self, request: Request) -> Result<bool> {
        match self
            .requests
            .as_ref()
            .context("Favicon worker stopped")?
            .try_send(request)
        {
            Ok(()) => Ok(true),
            Err(TrySendError::Full(_)) => Ok(false),
            Err(TrySendError::Disconnected(_)) => anyhow::bail!("Favicon worker disconnected"),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            eprintln!("tiny-switcher: favicon worker panicked");
        }
    }
}

#[cfg(test)]
mod tests {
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
}

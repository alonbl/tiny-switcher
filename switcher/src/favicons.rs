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
#[path = "../../tests/src/favicons.rs"]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use url::Url;

use crate::{Event, STOP, model::WindowKey};

#[path = "firefox_favicons.rs"]
mod firefox;

const QUERY_TIMEOUT: Duration = Duration::from_millis(250);
const MAXIMUM_ICON_BYTES: usize = 256 * 1024;
const MAXIMUM_BATCH_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    Safari,
    Firefox,
}

impl Browser {
    pub fn from_bundle_id(id: &str) -> Option<Self> {
        match id {
            "com.apple.Safari" => Some(Self::Safari),
            "org.mozilla.firefox" => Some(Self::Firefox),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Safari => "Safari",
            Self::Firefox => "Firefox",
        }
    }
}

fn stopping(cancelled: &AtomicBool) -> bool {
    cancelled.load(Ordering::Relaxed) || STOP.load(Ordering::Relaxed)
}

fn query<T>(
    db: &Connection,
    cancelled: &Arc<AtomicBool>,
    timeout: Duration,
    operation: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    ensure!(!stopping(cancelled), "Favicon query cancelled");
    let deadline = Instant::now() + timeout;
    let stop = Arc::clone(cancelled);
    db.progress_handler(
        1000,
        Some(move || stopping(&stop) || Instant::now() >= deadline),
    );
    let result = operation(db);
    db.progress_handler(0, None::<fn() -> bool>);
    ensure!(!stopping(cancelled), "Favicon query cancelled");
    ensure!(
        Instant::now() < deadline,
        "Favicon query exceeded its execution deadline"
    );
    result
}

#[derive(Default)]
struct Diagnostics {
    statuses: HashMap<Option<WindowKey>, String>,
}

impl Diagnostics {
    fn changed(&mut self, key: Option<WindowKey>, status: &str) -> bool {
        if self.statuses.get(&key).is_some_and(|last| last == status) {
            return false;
        }
        self.statuses.insert(key, status.into());
        true
    }

    fn retain_windows(&mut self, request: &Request) {
        let keys: HashSet<_> = request.windows.iter().map(|window| window.key).collect();
        self.statuses
            .retain(|key, _| key.is_none_or(|key| keys.contains(&key)));
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct WindowRequest {
    pub key: WindowKey,
    pub browser: Browser,
    pub url: Option<String>,
    pub url_pending: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub generation: u64,
    pub windows: Vec<WindowRequest>,
}

#[derive(Serialize)]
pub struct Icon {
    pub pid: i32,
    pub window_id: u32,
    pub page_id: Option<u64>,
    pub data: Option<String>,
    pub status: String,
}

pub struct Loaded {
    pub request: Request,
    pub icons: Vec<Icon>,
    pub cache_available: bool,
    pub retry: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct CachedIcon {
    path: PathBuf,
    site_icon: bool,
}

struct IconData {
    data: Vec<u8>,
    site_icon: bool,
}

fn read_icon(path: &Path, cancelled: &AtomicBool) -> Result<Vec<u8>> {
    ensure!(!stopping(cancelled), "Favicon read cancelled");
    let deadline = Instant::now() + QUERY_TIMEOUT;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .context("Cannot read Safari favicon file")?;
    let metadata = file
        .metadata()
        .context("Cannot inspect Safari favicon file")?;
    ensure!(metadata.is_file(), "Safari favicon is not a regular file");
    ensure!(
        metadata.len() > 0 && metadata.len() <= MAXIMUM_ICON_BYTES as u64,
        "Safari favicon is empty or exceeds its image size limit"
    );
    let mut data = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        ensure!(!stopping(cancelled), "Favicon read cancelled");
        ensure!(Instant::now() < deadline, "Safari favicon read timed out");
        let count = file
            .read(&mut buffer)
            .context("Cannot read Safari favicon bytes")?;
        ensure!(!stopping(cancelled), "Favicon read cancelled");
        ensure!(Instant::now() < deadline, "Safari favicon read timed out");
        if count == 0 {
            break;
        }
        ensure!(
            data.len() + count <= MAXIMUM_ICON_BYTES,
            "Safari favicon exceeds its image size limit"
        );
        data.extend_from_slice(&buffer[..count]);
    }
    ensure!(
        !data.is_empty() && data.len() as u64 == metadata.len(),
        "Safari favicon changed size while reading"
    );
    Ok(data)
}

#[derive(Default)]
struct Pages {
    next_id: u64,
    windows: HashMap<WindowKey, (Browser, String, u64)>,
}

impl Pages {
    fn retain_windows(&mut self, request: &Request) {
        if request.generation != 0 {
            let keys: HashSet<_> = request.windows.iter().map(|window| window.key).collect();
            self.windows.retain(|key, _| keys.contains(key));
        }
    }

    fn identify(&mut self, window: &WindowRequest) -> Result<Option<u64>> {
        let Some(url) = &window.url else {
            self.windows.remove(&window.key);
            return Ok(None);
        };
        if let Some((browser, previous, id)) = self.windows.get(&window.key)
            && *browser == window.browser
            && previous == url
        {
            return Ok(Some(*id));
        }
        self.next_id = self
            .next_id
            .checked_add(1)
            .context("Favicon page identity exhausted")?;
        self.windows
            .insert(window.key, (window.browser, url.clone(), self.next_id));
        Ok(Some(self.next_id))
    }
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

fn load(
    request: Request,
    root: &Path,
    firefox: &mut firefox::Cache,
    cancelled: &Arc<AtomicBool>,
    diagnostics: &mut Diagnostics,
    pages: &mut Pages,
) -> Option<Loaded> {
    if stopping(cancelled) {
        return None;
    }
    let needs_safari = request.generation == 0
        || request
            .windows
            .iter()
            .any(|window| window.browser == Browser::Safari);
    let database = needs_safari.then(|| -> Result<Connection> {
        let db =
            Connection::open_with_flags(root.join("favicons.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("Cannot read Safari favicon cache; check Full Disk Access")?;
        db.busy_timeout(Duration::from_millis(20))?;
        query(&db, cancelled, QUERY_TIMEOUT, |db| {
            Ok(db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?)
        })?;
        Ok(db)
    });
    let firefox_ready = if request
        .windows
        .iter()
        .any(|window| window.browser == Browser::Firefox && window.url.is_some())
    {
        firefox.refresh(cancelled)
    } else {
        Ok(())
    };
    if stopping(cancelled) {
        return None;
    }
    if let Some(database) = &database {
        let cache_status = match database {
            Ok(_) => "Cache available".into(),
            Err(error) => format!("{error:#}"),
        };
        if diagnostics.changed(None, &cache_status) {
            eprintln!("tiny-switcher: Safari favicons: {cache_status}");
        }
    }
    diagnostics.retain_windows(&request);
    pages.retain_windows(&request);
    let mut icons = Vec::with_capacity(request.windows.len());
    let mut retry = false;
    let mut image_bytes = 0;
    for window in &request.windows {
        let WindowRequest {
            key,
            browser,
            url,
            url_pending,
        } = window;
        if stopping(cancelled) {
            return None;
        }
        let page_id = match pages.identify(window) {
            Ok(id) => id,
            Err(error) => {
                eprintln!("tiny-switcher: {error:#}");
                STOP.store(true, Ordering::Relaxed);
                return None;
            }
        };
        let found = match (url, browser) {
            (None, _) => Ok(None),
            (Some(url), Browser::Safari) => match database.as_ref() {
                Some(Ok(db)) => query(db, cancelled, QUERY_TIMEOUT, |db| lookup(db, root, url))
                    .and_then(|icon| {
                        icon.map(|icon| {
                            Ok(IconData {
                                data: read_icon(&icon.path, cancelled)?,
                                site_icon: icon.site_icon,
                            })
                        }).transpose()
                    }),
                _ => Err(anyhow::anyhow!(
                    "Safari favicon cache unavailable; check Full Disk Access and restart tiny-switcher"
                )),
            },
            (Some(url), Browser::Firefox) => match &firefox_ready {
                Ok(()) => firefox.lookup(url, cancelled),
                Err(error) => Err(anyhow::anyhow!("{error:#}")),
            },
        }.and_then(|icon| {
            icon.map(|icon| {
                ensure!(
                    !icon.data.is_empty() && icon.data.len() <= MAXIMUM_ICON_BYTES,
                    "Favicon is empty or exceeds its image size limit"
                );
                ensure!(
                    image_bytes + icon.data.len() <= MAXIMUM_BATCH_BYTES,
                    "Favicon batch exceeds its image memory limit"
                );
                image_bytes += icon.data.len();
                Ok((STANDARD.encode(icon.data), icon.site_icon))
            }).transpose()
        });
        let name = browser.name();
        retry |= url.is_some() && !matches!(found, Ok(Some(_)));
        let (data, mut status) = if url.is_none() {
            (
                None,
                format!("{name} page URL not yet available; retrying through Accessibility"),
            )
        } else {
            match found {
                Ok(Some((data, site_icon))) => (
                    Some(data),
                    if site_icon {
                        format!("{name} cached site icon (exact page unavailable)")
                    } else {
                        format!("{name} page favicon")
                    },
                ),
                Ok(None) => (
                    None,
                    format!("No cached favicon for this {name} page or site"),
                ),
                Err(error) => (None, format!("{name} favicon unavailable: {error:#}")),
            }
        };
        if *url_pending && url.is_some() {
            status.push_str("; using cached page URL while Accessibility refresh is pending");
        }
        if stopping(cancelled) {
            return None;
        }
        if diagnostics.changed(Some(*key), &status) {
            eprintln!(
                "tiny-switcher: {name} favicon {}/{}: {status}",
                key.pid, key.id
            );
        }
        icons.push(Icon {
            pid: key.pid,
            window_id: key.id,
            page_id,
            data,
            status,
        });
    }
    Some(Loaded {
        request,
        icons,
        cache_available: matches!(database, Some(Ok(_))),
        retry,
    })
}

pub struct Worker {
    requests: Option<SyncSender<Request>>,
    thread: Option<JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
}

impl Worker {
    pub fn start(events: SyncSender<Event>) -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is missing")?);
        let root = home.join("Library/Safari/Favicon Cache");
        let mut firefox = firefox::Cache::new(home.join("Library/Application Support/Firefox"));
        let mut diagnostics = Diagnostics::default();
        let mut pages = Pages::default();
        Ok(Self::start_with_load(events, move |request, cancelled| {
            load(
                request,
                &root,
                &mut firefox,
                cancelled,
                &mut diagnostics,
                &mut pages,
            )
        }))
    }

    fn start_with_load(
        events: SyncSender<Event>,
        mut load: impl FnMut(Request, &Arc<AtomicBool>) -> Option<Loaded> + Send + 'static,
    ) -> Self {
        let (requests, receiver) = sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        let thread = std::thread::spawn(move || {
            for request in receiver {
                if stopping(&stop) {
                    break;
                }
                let Some(loaded) = load(request, &stop) else {
                    break;
                };
                if stopping(&stop) {
                    break;
                }
                if events.try_send(Event::Favicons(loaded)).is_err() {
                    eprintln!("tiny-switcher: favicon result queue full or closed; stopping");
                    STOP.store(true, Ordering::Relaxed);
                    break;
                }
            }
        });
        Self {
            requests: Some(requests),
            thread: Some(thread),
            cancelled,
        }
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
        self.cancelled.store(true, Ordering::Relaxed);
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

use crate::model::{PageId, SessionGeneration};
use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use url::Url;

use crate::{Event, STOP, model::WindowKey};

#[path = "firefox_favicons.rs"]
mod firefox;

const QUERY_TIMEOUT: Duration = Duration::from_millis(250);
const BATCH_TIMEOUT: Duration = Duration::from_secs(2);

fn query_budget(deadline: Instant) -> Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    ensure!(!remaining.is_zero(), "Favicon batch timed out");
    Ok(QUERY_TIMEOUT.min(remaining))
}
const MAXIMUM_ICON_BYTES: usize = 256 * 1024;
const MAXIMUM_BATCH_BYTES: usize = 16 * 1024 * 1024;
pub const BATCH_CAPACITY: usize = MAXIMUM_BATCH_BYTES / MAXIMUM_ICON_BYTES;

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
    windows: VecDeque<WindowKey>,
}

impl Diagnostics {
    fn changed(&mut self, key: Option<WindowKey>, status: &str) -> bool {
        if self.statuses.get(&key).is_some_and(|last| last == status) {
            return false;
        }
        if self.statuses.insert(key, status.into()).is_none()
            && let Some(window) = key
        {
            self.windows.push_back(window);
            if self.windows.len() > 1024
                && let Some(oldest) = self.windows.pop_front()
            {
                self.statuses.remove(&Some(oldest));
            }
        }
        true
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct WindowRequest {
    pub key: WindowKey,
    pub browser: Browser,
    pub page_id: Option<PageId>,
    pub url: Option<String>,
    pub url_pending: bool,
}

impl WindowRequest {
    fn cache_url(&self) -> Option<&str> {
        self.url.as_deref().filter(|url| {
            (url.starts_with("https://") || url.starts_with("http://")) && Url::parse(url).is_ok()
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub generation: SessionGeneration,
    pub windows: Vec<WindowRequest>,
}

#[derive(Serialize)]
pub struct Icon {
    pub pid: i32,
    pub window_id: u32,
    pub page_id: Option<PageId>,
    pub data: Option<String>,
    pub status: String,
}

pub enum Job {
    Access,
    Icons(Request),
}

pub enum Loaded {
    Access(bool),
    Icons(Batch),
    Cancelled,
}

pub struct Batch {
    pub request: Request,
    // One result per attempted request, in order. The remaining suffix is deferred.
    pub icons: Vec<Icon>,
    pub retry: HashMap<WindowKey, RetryReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryReason {
    Read,
    Missing,
    Access,
}

#[derive(Debug, PartialEq, Eq)]
struct CachedIcon {
    path: PathBuf,
    site_icon: bool,
}

struct IconData {
    data: Vec<u8>,
    site_icon: bool,
    retry: bool,
}

impl IconData {
    fn encode(self, total: &mut usize) -> Result<Lookup> {
        ensure!(
            !self.data.is_empty() && self.data.len() <= MAXIMUM_ICON_BYTES,
            "Favicon is empty or exceeds its image size limit"
        );
        ensure!(
            *total + self.data.len() <= MAXIMUM_BATCH_BYTES,
            "Favicon batch exceeds its image memory limit"
        );
        *total += self.data.len();
        Ok(Lookup::Found {
            data: STANDARD.encode(self.data),
            site: self.site_icon,
            retry: self.retry,
        })
    }
}

enum Lookup {
    Found {
        data: String,
        site: bool,
        retry: bool,
    },
    NoUrl,
    Unsupported,
    Missing,
    Failed(RetryReason, anyhow::Error),
}

impl Lookup {
    fn retry(&self) -> Option<RetryReason> {
        match self {
            Self::Missing => Some(RetryReason::Missing),
            Self::Found { retry: true, .. } => Some(RetryReason::Read),
            Self::Failed(reason, _) => Some(*reason),
            _ => None,
        }
    }

    fn present(self, window: &WindowRequest) -> Icon {
        let name = window.browser.name();
        let (data, mut status) = match self {
            Self::Found {
                data, site: true, ..
            } => (
                Some(data),
                format!("{name} cached site icon (exact page unavailable)"),
            ),
            Self::Found {
                data, site: false, ..
            } => (Some(data), format!("{name} page favicon")),
            Self::NoUrl => (
                None,
                format!("{name} page URL not yet available; retrying through Accessibility"),
            ),
            Self::Missing | Self::Unsupported => (
                None,
                format!("No cached favicon for this {name} page or site"),
            ),
            Self::Failed(_, error) => (None, format!("{name} favicon unavailable: {error:#}")),
        };
        if window.url_pending && window.url.is_some() {
            status.push_str("; using cached page URL while Accessibility refresh is pending");
        }
        Icon {
            pid: window.key.pid,
            window_id: window.key.id,
            page_id: window.page_id,
            data,
            status,
        }
    }
}

#[derive(Default)]
struct BatchCache {
    safari: Option<Result<Connection>>,
    firefox_ready: Option<Result<()>>,
    image_bytes: usize,
}

impl BatchCache {
    fn lookup(
        &mut self,
        window: &WindowRequest,
        root: &Path,
        firefox: &mut firefox::Cache,
        cancelled: &Arc<AtomicBool>,
        diagnostics: &mut Diagnostics,
        deadline: Instant,
    ) -> Lookup {
        let Some(url) = window.cache_url() else {
            return if window.url.is_none() {
                Lookup::NoUrl
            } else {
                Lookup::Unsupported
            };
        };
        let found = match window.browser {
            Browser::Safari => {
                let db = self
                    .safari
                    .get_or_insert_with(|| safari_database(root, cancelled, diagnostics));
                match db {
                    Ok(db) => safari_icon(db, root, url, cancelled, deadline),
                    Err(error) => {
                        let reason = match error
                            .downcast_ref::<rusqlite::Error>()
                            .and_then(|e| e.sqlite_error_code())
                        {
                            Some(
                                rusqlite::ErrorCode::CannotOpen
                                | rusqlite::ErrorCode::PermissionDenied,
                            ) => RetryReason::Access,
                            _ => RetryReason::Read,
                        };
                        return Lookup::Failed(
                            reason,
                            anyhow::anyhow!(
                                "Safari favicon cache unavailable; check Full Disk Access and restart tiny-switcher: {error:#}"
                            ),
                        );
                    }
                }
            }
            Browser::Firefox => match self
                .firefox_ready
                .get_or_insert_with(|| firefox.refresh(cancelled, deadline))
            {
                Ok(()) => firefox.lookup(url, cancelled, deadline),
                Err(error) => Err(anyhow::anyhow!("{error:#}")),
            },
        };
        match found.and_then(|icon| {
            icon.map(|icon| icon.encode(&mut self.image_bytes))
                .transpose()
        }) {
            Ok(Some(found)) => found,
            Ok(None) => Lookup::Missing,
            Err(error) => Lookup::Failed(RetryReason::Read, error),
        }
    }
}

fn safari_icon(
    db: &Connection,
    root: &Path,
    url: &str,
    cancelled: &Arc<AtomicBool>,
    deadline: Instant,
) -> Result<Option<IconData>> {
    let deadline = deadline.min(Instant::now() + QUERY_TIMEOUT);
    query(db, cancelled, query_budget(deadline)?, |db| {
        lookup_with(db, root, url, |icon, retry| {
            query_budget(deadline)?;
            Ok(IconData {
                data: read_icon(&icon.path, cancelled)?,
                site_icon: icon.site_icon,
                retry,
            })
        })
    })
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

struct Candidates<'a> {
    pages: Vec<&'a str>,
    origin: String,
    root: String,
    pattern: String,
}

impl<'a> Candidates<'a> {
    fn new(raw: &'a str) -> Result<Option<Self>> {
        if !(raw.starts_with("https://") || raw.starts_with("http://")) {
            return Ok(None);
        }
        let url = raw.split('#').next().unwrap_or(raw);
        let mut pages = vec![raw];
        if raw != url {
            pages.push(url);
        }
        if !url.contains('?')
            && let Some(trimmed) = url.strip_suffix('/')
        {
            pages.push(trimmed);
        }
        let origin = Url::parse(url)
            .context("Invalid page URL")?
            .origin()
            .ascii_serialization();
        let root = format!("{origin}/");
        let pattern = format!(
            "{}%",
            root.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        Ok(Some(Self {
            pages,
            origin,
            root,
            pattern,
        }))
    }
}

fn lookup_with<T>(
    db: &Connection,
    root: &Path,
    raw: &str,
    mut read: impl FnMut(CachedIcon, bool) -> Result<T>,
) -> Result<Option<T>> {
    let Some(candidates) = Candidates::new(raw)? else {
        return Ok(None);
    };
    let mut failed = None;
    let mut tried = std::collections::HashSet::new();
    let searches = candidates
        .pages
        .into_iter()
        .map(|page| (page, false, false))
        .chain([
            (&*candidates.root, true, false),
            (&*candidates.origin, true, false),
            (&*candidates.pattern, true, true),
        ]);
    for (value, site_icon, shared) in searches {
        let mut statement = db.prepare_cached(if shared {
            "SELECT uuid FROM page_url WHERE url LIKE ?1 ESCAPE '\\'
             GROUP BY uuid ORDER BY COUNT(*) DESC, uuid LIMIT 8"
        } else {
            "SELECT uuid FROM page_url WHERE url = ?1 LIMIT 8"
        })?;
        for uuid in statement.query_map([value], |row| row.get::<_, String>(0))? {
            let uuid = uuid?;
            ensure!(
                !uuid.is_empty() && uuid.len() <= 1024,
                "Invalid Safari favicon identifier"
            );
            if !tried.insert(uuid.clone()) {
                continue;
            }
            let name = format!("{:X}", md5::compute(uuid.as_bytes()));
            let icon = CachedIcon {
                path: root.join("favicons").join(name),
                site_icon,
            };
            match read(icon, failed.is_some()) {
                Ok(result) => return Ok(Some(result)),
                Err(error) => {
                    failed.get_or_insert(error);
                }
            }
        }
    }
    failed.map_or(Ok(None), Err)
}

fn safari_database(
    root: &Path,
    cancelled: &Arc<AtomicBool>,
    diagnostics: &mut Diagnostics,
) -> Result<Connection> {
    let database = (|| -> Result<Connection> {
        let db =
            Connection::open_with_flags(root.join("favicons.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("Cannot read Safari favicon cache; check Full Disk Access")?;
        db.busy_timeout(Duration::from_millis(20))?;
        query(&db, cancelled, QUERY_TIMEOUT, |db| {
            Ok(db.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?)
        })?;
        Ok(db)
    })();
    let cache_status = match &database {
        Ok(_) => "Cache available".into(),
        Err(error) => format!("{error:#}"),
    };
    if diagnostics.changed(None, &cache_status) {
        eprintln!("tiny-switcher: Safari favicons: {cache_status}");
    }
    database
}

fn load(
    request: Request,
    root: &Path,
    firefox: &mut firefox::Cache,
    cancelled: &Arc<AtomicBool>,
    diagnostics: &mut Diagnostics,
) -> Option<Batch> {
    load_with_clock(request, root, firefox, cancelled, diagnostics, Instant::now)
}

fn load_with_clock(
    request: Request,
    root: &Path,
    firefox: &mut firefox::Cache,
    cancelled: &Arc<AtomicBool>,
    diagnostics: &mut Diagnostics,
    mut now: impl FnMut() -> Instant,
) -> Option<Batch> {
    if stopping(cancelled) {
        return None;
    }
    let mut cache = BatchCache::default();
    let mut icons = Vec::with_capacity(request.windows.len());
    let mut retry = HashMap::new();
    let deadline = now() + BATCH_TIMEOUT;
    for window in &request.windows {
        if stopping(cancelled) {
            return None;
        }
        if !icons.is_empty() && now() >= deadline {
            break;
        }
        let result = cache.lookup(window, root, firefox, cancelled, diagnostics, deadline);
        if stopping(cancelled) {
            return None;
        }
        if let Some(reason) = result.retry() {
            retry.insert(window.key, reason);
        }
        let icon = result.present(window);
        if diagnostics.changed(Some(window.key), &icon.status) {
            eprintln!(
                "tiny-switcher: {} favicon {}/{}: {}",
                window.browser.name(),
                icon.pid,
                icon.window_id,
                icon.status
            );
        }
        icons.push(icon);
    }
    Some(Batch {
        request,
        icons,
        retry,
    })
}

pub struct Worker {
    requests: Option<SyncSender<(Job, Arc<AtomicBool>)>>,
    thread: Option<JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
    batch_cancelled: Arc<AtomicBool>,
}

impl Worker {
    pub fn start(events: SyncSender<Event>) -> Result<Self> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is missing")?);
        Ok(Self::start_at(events, &home))
    }

    fn start_at(events: SyncSender<Event>, home: &Path) -> Self {
        let root = home.join("Library/Safari/Favicon Cache");
        let firefox = firefox::Cache::new(home.join("Library/Application Support/Firefox"));
        let mut diagnostics = Diagnostics::default();
        Self::start_with_load(events, firefox, move |job, firefox, cancelled| match job {
            Job::Access => Some(Loaded::Access(
                safari_database(&root, cancelled, &mut diagnostics).is_ok(),
            )),
            Job::Icons(request) => {
                load(request, &root, firefox, cancelled, &mut diagnostics).map(Loaded::Icons)
            }
        })
    }

    fn start_with_load(
        events: SyncSender<Event>,
        mut firefox: firefox::Cache,
        mut load: impl FnMut(Job, &mut firefox::Cache, &Arc<AtomicBool>) -> Option<Loaded>
        + Send
        + 'static,
    ) -> Self {
        let (requests, receiver) = sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        let thread = std::thread::spawn(move || {
            loop {
                let (request, token) = match firefox.idle_timeout(Instant::now()) {
                    Some(timeout) => match receiver.recv_timeout(timeout) {
                        Ok(request) => request,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    },
                    None => match receiver.recv() {
                        Ok(request) => request,
                        Err(_) => break,
                    },
                };
                if stopping(&stop) {
                    break;
                }
                let loaded = load(request, &mut firefox, &token);
                if stopping(&stop) {
                    break;
                }
                let loaded = if stopping(&token) {
                    Loaded::Cancelled
                } else if let Some(loaded) = loaded {
                    loaded
                } else {
                    break;
                };
                if events.try_send(Event::Favicons(loaded)).is_err() {
                    crate::app::fail(anyhow::anyhow!("Favicon result queue full or closed"));
                    break;
                }
            }
        });
        Self {
            requests: Some(requests),
            thread: Some(thread),
            cancelled,
            batch_cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_batch(&self) {
        self.batch_cancelled.store(true, Ordering::Relaxed);
    }

    pub fn batch_cancelled(&self) -> bool {
        self.batch_cancelled.load(Ordering::Relaxed)
    }

    pub fn submit(&mut self, request: Job) -> Result<()> {
        let token = match &request {
            Job::Access => self.cancelled.clone(),
            Job::Icons(_) => {
                if self.batch_cancelled() {
                    self.batch_cancelled = Arc::new(AtomicBool::new(false));
                }
                self.batch_cancelled.clone()
            }
        };
        match self
            .requests
            .as_ref()
            .context("Favicon worker stopped")?
            .try_send((request, token))
        {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => anyhow::bail!("Unexpected outstanding favicon job"),
            Err(TrySendError::Disconnected(_)) => anyhow::bail!("Favicon worker disconnected"),
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.cancel_batch();
        self.requests.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            crate::app::fail(anyhow::anyhow!("Favicon worker panicked"));
        }
    }
}

#[cfg(test)]
#[path = "../../tests/src/favicons.rs"]
mod tests;

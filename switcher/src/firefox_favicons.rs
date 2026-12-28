use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use tempfile::TempDir;
use url::Url;

use super::{IconData, MAXIMUM_ICON_BYTES, QUERY_TIMEOUT, query, query_budget, stopping};

const MAXIMUM_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;
const SNAPSHOT_IDLE: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn stamp(path: &Path) -> Result<Option<Stamp>> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).context("Cannot inspect Firefox favicon cache"),
    };
    ensure!(
        metadata.is_file(),
        "Firefox favicon cache is not a regular file"
    );
    Ok(Some(Stamp {
        device: metadata.dev(),
        inode: metadata.ino(),
        bytes: metadata.len(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    }))
}

fn profiles(root: &Path) -> Result<Vec<PathBuf>> {
    let mut text = String::new();
    File::open(root.join("profiles.ini"))
        .context("Cannot read Firefox profiles.ini")?
        .take(64 * 1024 + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() <= 64 * 1024,
        "Firefox profile registry exceeds its size limit"
    );
    let mut paths = Vec::new();
    let mut profile = false;
    let mut path = None;
    let mut relative = None;
    for line in text.lines().chain(std::iter::once("[End]")) {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.starts_with('[') && line.ends_with(']') {
            if profile {
                let path = PathBuf::from(path.take().context("Firefox profile has no path")?);
                let path = match relative
                    .take()
                    .context("Firefox profile has no IsRelative flag")?
                {
                    true => {
                        ensure!(
                            !path.as_os_str().is_empty()
                                && path
                                    .components()
                                    .all(|part| matches!(part, Component::Normal(_))),
                            "Invalid relative Firefox profile path"
                        );
                        root.join(path)
                    }
                    false => {
                        ensure!(path.is_absolute(), "Invalid absolute Firefox profile path");
                        path
                    }
                }
                .join("favicons.sqlite");
                if !paths.contains(&path) && path.try_exists()? {
                    paths.push(path);
                    ensure!(
                        paths.len() <= 16,
                        "Firefox favicon lookup exceeds its profile limit"
                    );
                }
            }
            let section = &line[1..line.len() - 1];
            profile = section.strip_prefix("Profile").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
            });
        } else if profile && let Some((key, value)) = line.split_once('=') {
            match key.trim() {
                "Path" => {
                    ensure!(path.is_none(), "Duplicate Firefox profile path");
                    path = Some(value.trim().to_owned());
                }
                "IsRelative" => {
                    ensure!(
                        relative.is_none(),
                        "Duplicate Firefox profile IsRelative flag"
                    );
                    relative = Some(match value.trim() {
                        "1" => true,
                        "0" => false,
                        _ => anyhow::bail!("Invalid Firefox profile IsRelative flag"),
                    });
                }
                _ => {}
            }
        }
    }
    Ok(paths)
}

#[derive(PartialEq, Eq)]
struct Source {
    path: PathBuf,
    database: Stamp,
    wal: Option<Stamp>,
}

fn sources(paths: Vec<PathBuf>) -> Result<Vec<Source>> {
    paths
        .into_iter()
        .map(|path| {
            let database = stamp(&path)?.context("Firefox favicon cache disappeared")?;
            let wal = stamp(&path.with_extension("sqlite-wal"))?;
            Ok(Source {
                path,
                database,
                wal,
            })
        })
        .collect()
}

fn copy(
    source: &Path,
    destination: &Path,
    expected: u64,
    cancelled: &AtomicBool,
    deadline: Instant,
) -> Result<()> {
    let mut input = File::open(source)?;
    let mut output = File::create_new(destination)?;
    let mut buffer = [0; 64 * 1024];
    let mut total = 0;
    loop {
        ensure!(!stopping(cancelled), "Firefox favicon snapshot cancelled");
        ensure!(
            Instant::now() < deadline,
            "Firefox favicon snapshot timed out"
        );
        let length = input.read(&mut buffer)?;
        if length == 0 {
            ensure!(
                total == expected,
                "Firefox favicon cache changed size during snapshot"
            );
            return Ok(());
        }
        total += length as u64;
        ensure!(
            total <= expected,
            "Firefox favicon cache changed size during snapshot"
        );
        output.write_all(&buffer[..length])?;
    }
}

struct Snapshot {
    databases: Vec<Connection>,
    _directory: TempDir,
    sources: Vec<Source>,
    expires: Instant,
}

impl Snapshot {
    fn read(
        sources: Vec<Source>,
        cancelled: &Arc<AtomicBool>,
        batch_deadline: Instant,
    ) -> Result<Self> {
        let bytes: u64 = sources
            .iter()
            .map(|source| {
                source
                    .database
                    .bytes
                    .saturating_add(source.wal.as_ref().map_or(0, |wal| wal.bytes))
            })
            .try_fold(0_u64, |sum, bytes| sum.checked_add(bytes))
            .context("Firefox favicon cache size overflow")?;
        ensure!(
            bytes <= MAXIMUM_SNAPSHOT_BYTES,
            "Firefox favicon caches exceed their size limit"
        );
        let directory = tempfile::Builder::new()
            .prefix("tiny-switcher-firefox-")
            // The copied cache lists visited pages.
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let deadline = batch_deadline.min(Instant::now() + QUERY_TIMEOUT);
        for (index, source) in sources.iter().enumerate() {
            let root = directory.path().join(index.to_string());
            fs::create_dir(&root)?;
            copy(
                &source.path,
                &root.join("favicons.sqlite"),
                source.database.bytes,
                cancelled,
                deadline,
            )?;
            if let Some(wal) = &source.wal {
                copy(
                    &source.path.with_extension("sqlite-wal"),
                    &root.join("favicons.sqlite-wal"),
                    wal.bytes,
                    cancelled,
                    deadline,
                )?;
            }
        }
        let after = self::sources(sources.iter().map(|source| source.path.clone()).collect())?;
        ensure!(
            sources == after,
            "Firefox favicon cache changed during snapshot; retry"
        );
        let mut databases = Vec::new();
        for index in 0..sources.len() {
            ensure!(!stopping(cancelled), "Firefox favicon snapshot cancelled");
            let budget = query_budget(batch_deadline)?;
            // SQLite recovers the copied WAL into our private snapshot, never Firefox's files.
            let db = Connection::open_with_flags(
                directory
                    .path()
                    .join(index.to_string())
                    .join("favicons.sqlite"),
                OpenFlags::SQLITE_OPEN_READ_WRITE,
            )?;
            db.execute_batch("PRAGMA query_only = ON")?;
            query(&db, cancelled, budget, |db| {
                let result: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
                ensure!(
                    result == "ok",
                    "Firefox favicon snapshot failed its integrity check"
                );
                Ok(())
            })?;
            databases.push(db);
        }
        Ok(Self {
            databases,
            _directory: directory,
            sources,
            expires: Instant::now() + SNAPSHOT_IDLE,
        })
    }
}

#[derive(Clone, Copy)]
enum Match {
    Page,
    Site,
    RootIcon,
}

fn lookup(db: &Connection, value: &str, kind: Match) -> Result<Option<Vec<u8>>> {
    let pages = "moz_pages_w_icons p
         JOIN moz_icons_to_pages ip ON ip.page_id = p.id
         JOIN moz_icons i ON i.id = ip.icon_id";
    let (source, predicate, order) = match kind {
        Match::Page => (pages, "p.page_url = ?1", "i.width DESC, i.id"),
        Match::Site => (
            pages,
            "p.page_url LIKE ?1 ESCAPE '\\'",
            "COUNT(*) DESC, i.width DESC, i.id",
        ),
        Match::RootIcon => (
            "moz_icons i",
            "i.root = 1 AND i.icon_url = ?1",
            "i.width DESC, i.id",
        ),
    };
    let sql = format!(
        "SELECT CASE WHEN length(i.data) BETWEEN 1 AND {MAXIMUM_ICON_BYTES}
         THEN i.data END FROM {source}
         WHERE {predicate} AND i.width BETWEEN 1 AND 4096
         GROUP BY i.id ORDER BY {order} LIMIT 1"
    );
    let mut statement = db.prepare_cached(&sql)?;
    let data = statement
        .query_row([value], |row| {
            let blob = row.get_ref(0)?.as_blob()?;
            if blob.is_empty() || blob.len() > MAXIMUM_ICON_BYTES {
                return Err(rusqlite::Error::InvalidQuery);
            }
            Ok(blob.to_vec())
        })
        .optional()
        .context("Cannot read a bounded Firefox raster favicon")?;
    Ok(data)
}

pub(super) struct Cache {
    root: PathBuf,
    snapshot: Option<Snapshot>,
}

impl Cache {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            snapshot: None,
        }
    }

    pub(super) fn refresh(&mut self, cancelled: &Arc<AtomicBool>, deadline: Instant) -> Result<()> {
        let sources = sources(profiles(&self.root)?)?;
        if let Some(snapshot) = &mut self.snapshot
            && snapshot.sources == sources
        {
            snapshot.expires = Instant::now() + SNAPSHOT_IDLE;
        } else {
            self.snapshot = None;
            self.snapshot = Some(Snapshot::read(sources, cancelled, deadline)?);
        }
        Ok(())
    }

    pub(super) fn idle_timeout(&mut self, now: Instant) -> Option<Duration> {
        let expires = self.snapshot.as_ref()?.expires;
        if now >= expires {
            self.snapshot = None;
            return None;
        }
        Some(expires - now)
    }

    pub(super) fn lookup(
        &mut self,
        raw: &str,
        cancelled: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<Option<IconData>> {
        if !(raw.starts_with("https://") || raw.starts_with("http://")) {
            return Ok(None);
        }
        let snapshot = self
            .snapshot
            .as_ref()
            .context("Firefox favicon snapshot unavailable")?;
        let url = raw.split('#').next().unwrap_or(raw);
        let mut candidates = vec![raw];
        if url != raw {
            candidates.push(url);
        }
        if !url.contains('?')
            && let Some(trimmed) = url.strip_suffix('/')
        {
            candidates.push(trimmed);
        }
        let parsed = Url::parse(url).context("Invalid Firefox page URL")?;
        let origin = parsed.origin().ascii_serialization();
        let root = format!("{origin}/");
        let root_icon = format!("{root}favicon.ico");
        let pattern = format!(
            "{}%",
            root.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let searches = candidates
            .into_iter()
            .map(|url| (url, Match::Page, false))
            .chain([
                (&*root, Match::Page, true),
                (&*origin, Match::Page, true),
                (&*root_icon, Match::RootIcon, true),
                (&*pattern, Match::Site, true),
            ]);
        for (value, kind, site_icon) in searches {
            for db in &snapshot.databases {
                if let Some(bytes) = query(db, cancelled, query_budget(deadline)?, |db| {
                    lookup(db, value, kind)
                })? {
                    return Ok(Some(IconData {
                        data: bytes,
                        site_icon,
                    }));
                }
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
#[path = "../../tests/src/firefox_favicons.rs"]
mod tests;

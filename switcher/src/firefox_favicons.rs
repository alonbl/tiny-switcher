use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::Candidates;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use tempfile::TempDir;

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

#[derive(Debug, Default)]
struct Sources {
    files: Vec<Source>,
    failure: Option<String>,
}

fn profiles(root: &Path) -> Result<Sources> {
    let mut text = String::new();
    File::open(root.join("profiles.ini"))
        .context("Cannot read Firefox profiles.ini")?
        .take(64 * 1024 + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() <= 64 * 1024,
        "Firefox profile registry exceeds its size limit"
    );
    let mut sources = Sources::default();
    let mut lines = text
        .lines()
        .map(|line| line.trim().trim_start_matches('\u{feff}'))
        .peekable();
    let mut paths = std::collections::HashSet::new();
    while let Some(line) = lines.next() {
        let Some(suffix) = line
            .strip_prefix("[Profile")
            .and_then(|s| s.strip_suffix(']'))
        else {
            continue;
        };
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let section = std::iter::from_fn(|| lines.next_if(|line| !line.starts_with('[')));
        let path = profile_path(root, section);
        let result = path.and_then(|path| {
            if !paths.insert(path.clone()) {
                return Ok(None);
            }
            Source::read(path)
        });
        ensure!(
            paths.len() <= 16,
            "Firefox favicon lookup exceeds its profile limit"
        );
        match result {
            Ok(Some(file)) => sources.files.push(file),
            Ok(None) => {}
            Err(error) => {
                sources.failure.get_or_insert_with(|| format!("{error:#}"));
            }
        }
    }
    if sources.files.is_empty()
        && let Some(error) = sources.failure
    {
        anyhow::bail!("{error}");
    }
    Ok(sources)
}

fn profile_path<'a>(root: &Path, lines: impl Iterator<Item = &'a str>) -> Result<PathBuf> {
    let mut path = None;
    let mut relative = None;
    for line in lines {
        if let Some((key, value)) = line.split_once('=') {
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
    let path = PathBuf::from(path.context("Firefox profile has no path")?);
    let path = if relative.context("Firefox profile has no IsRelative flag")? {
        ensure!(
            !path.as_os_str().is_empty()
                && path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
            "Invalid relative Firefox profile path"
        );
        root.join(path)
    } else {
        ensure!(path.is_absolute(), "Invalid absolute Firefox profile path");
        path
    };
    Ok(path.join("favicons.sqlite"))
}

#[derive(Debug, PartialEq, Eq)]
struct Source {
    path: PathBuf,
    database: Stamp,
    wal: Option<Stamp>,
}

impl Source {
    fn read(path: PathBuf) -> Result<Option<Self>> {
        let Some(database) = stamp(&path)? else {
            return Ok(None);
        };
        let wal = stamp(&path.with_extension("sqlite-wal"))?;
        Ok(Some(Source {
            path,
            database,
            wal,
        }))
    }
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
    failure: Option<String>,
    expires: Instant,
}

impl Snapshot {
    fn read(
        sources: Sources,
        cancelled: &Arc<AtomicBool>,
        batch_deadline: Instant,
    ) -> Result<Self> {
        Self::read_until(
            sources,
            cancelled,
            batch_deadline.min(Instant::now() + QUERY_TIMEOUT),
            Instant::now,
        )
    }

    fn read_until(
        sources: Sources,
        cancelled: &Arc<AtomicBool>,
        deadline: Instant,
        mut now: impl FnMut() -> Instant,
    ) -> Result<Self> {
        let mut remaining = MAXIMUM_SNAPSHOT_BYTES;
        let mut failure = sources.failure;
        let mut databases = Vec::new();
        let directory = tempfile::Builder::new()
            .prefix("tiny-switcher-firefox-")
            // The copied cache lists visited pages.
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        for (index, source) in sources.files.iter().enumerate() {
            ensure!(!stopping(cancelled), "Firefox favicon snapshot cancelled");
            let start = now();
            if start >= deadline {
                failure.get_or_insert_with(|| "Firefox favicon snapshot timed out".into());
                break;
            }
            let size = source
                .database
                .bytes
                .saturating_add(source.wal.as_ref().map_or(0, |wal| wal.bytes));
            let Some(left) = remaining.checked_sub(size) else {
                failure
                    .get_or_insert_with(|| "Firefox favicon caches exceed their size limit".into());
                continue;
            };
            let profile = TempDir::new_in(directory.path())?;
            // Leave time for later profiles; unused time carries forward.
            let profiles_left = u32::try_from(sources.files.len() - index)?;
            let profile_deadline = start + (deadline - start) / profiles_left;
            match Self::open_profile(source, profile.path(), cancelled, profile_deadline) {
                Ok(db) => {
                    // The enclosing snapshot owns successful profiles until the connections close.
                    let _ = profile.keep();
                    remaining = left;
                    databases.push(db);
                }
                Err(error) => {
                    profile
                        .close()
                        .context("Cannot remove incomplete Firefox snapshot")?;
                    if stopping(cancelled) {
                        return Err(error);
                    }
                    failure.get_or_insert_with(|| format!("{error:#}"));
                }
            }
        }
        if databases.is_empty()
            && let Some(error) = failure
        {
            anyhow::bail!("{error}");
        }
        Ok(Self {
            databases,
            _directory: directory,
            sources: sources.files,
            failure,
            expires: Instant::now() + SNAPSHOT_IDLE,
        })
    }

    fn open_profile(
        source: &Source,
        root: &Path,
        cancelled: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<Connection> {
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
        ensure!(
            Source::read(source.path.clone())?.as_ref() == Some(source),
            "Firefox favicon cache changed during snapshot; retry"
        );
        ensure!(!stopping(cancelled), "Firefox favicon snapshot cancelled");
        // SQLite recovers the copied WAL into our private snapshot, never Firefox's files.
        let mut db = Connection::open_with_flags(
            root.join("favicons.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.execute_batch("PRAGMA query_only = ON")?;
        query(&mut db, cancelled, query_budget(deadline)?, |db| {
            let result: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
            ensure!(
                result == "ok",
                "Firefox favicon snapshot failed its integrity check"
            );
            Ok(())
        })?;
        Ok(db)
    }
}

#[derive(Clone, Copy)]
enum Match {
    Page,
    Site,
    RootIcon,
}

enum Raster {
    Usable(Vec<u8>),
    Invalid,
}

fn lookup(db: &Connection, value: &str, kind: Match) -> Result<Option<Raster>> {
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
        "SELECT CASE WHEN typeof(i.data) = 'blob' AND length(i.data) BETWEEN 1 AND {MAXIMUM_ICON_BYTES}
         THEN i.data END AS bounded FROM {source}
         WHERE {predicate} AND i.width BETWEEN 1 AND 4096
         GROUP BY i.id ORDER BY bounded IS NULL, {order} LIMIT 1"
    );
    let mut statement = db.prepare_cached(&sql)?;
    let data = statement
        .query_row([value], |row| {
            Ok(match row.get(0)? {
                Some(bytes) => Raster::Usable(bytes),
                None => Raster::Invalid,
            })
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
        let sources = profiles(&self.root)?;
        if let Some(snapshot) = &mut self.snapshot
            && snapshot.failure.is_none()
            && sources.failure.is_none()
            && snapshot.sources == sources.files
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
        let Some(Candidates {
            pages,
            root,
            origin,
            pattern,
        }) = Candidates::new(raw)?
        else {
            return Ok(None);
        };
        let snapshot = self
            .snapshot
            .as_mut()
            .context("Firefox favicon snapshot unavailable")?;
        let root_icon = format!("{root}favicon.ico");
        let searches = pages
            .into_iter()
            .map(|url| (url, Match::Page, false))
            .chain([
                (&*root, Match::Page, true),
                (&*origin, Match::Page, true),
                (&*root_icon, Match::RootIcon, true),
                (&*pattern, Match::Site, true),
            ]);
        let mut failure = snapshot.failure.clone();
        for (value, kind, site_icon) in searches {
            for db in &mut snapshot.databases {
                let limit = deadline.min(Instant::now() + QUERY_TIMEOUT);
                match query(db, cancelled, query_budget(limit)?, |db| {
                    lookup(db, value, kind)
                }) {
                    Ok(Some(Raster::Usable(bytes))) => {
                        return Ok(Some(IconData {
                            data: bytes,
                            site_icon,
                            retry: site_icon && failure.is_some(),
                        }));
                    }
                    Ok(Some(Raster::Invalid)) => {
                        failure.get_or_insert_with(|| {
                            "Cannot read a bounded Firefox raster favicon".into()
                        });
                    }
                    Ok(None) => {}
                    Err(error) => {
                        if stopping(cancelled) || Instant::now() >= deadline {
                            return Err(error);
                        }
                        failure.get_or_insert_with(|| format!("{error:#}"));
                    }
                }
            }
        }
        if let Some(error) = failure {
            anyhow::bail!("{error}");
        }
        Ok(None)
    }
}

#[cfg(test)]
#[path = "../../tests/src/firefox_favicons.rs"]
mod tests;

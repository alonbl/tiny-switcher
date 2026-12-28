use super::{
    Candidates, Diagnostics, IconData, MAXIMUM_ICON_BYTES, QUERY_TIMEOUT, query, query_budget,
    stopping,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Eq)]
struct CachedIcon {
    path: PathBuf,
    site_icon: bool,
}

pub(super) fn icon(
    db: &mut Connection,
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

pub(super) fn database(
    root: &Path,
    cancelled: &Arc<AtomicBool>,
    diagnostics: &mut Diagnostics,
) -> Result<Connection> {
    let database = (|| -> Result<Connection> {
        let mut db =
            Connection::open_with_flags(root.join("favicons.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)
                .context("Cannot read Safari favicon cache; check Full Disk Access")?;
        db.busy_timeout(Duration::from_millis(20))?;
        query(&mut db, cancelled, QUERY_TIMEOUT, |db| {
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

#[cfg(test)]
#[path = "../../tests/src/safari_favicons.rs"]
mod tests;

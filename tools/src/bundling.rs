use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, ensure};

fn build_bundle(root: &Path, bundle: &Path) -> Result<PathBuf> {
    let root = root
        .canonicalize()
        .context("Cannot resolve build directory")?;
    let relative = bundle
        .strip_prefix(&root)
        .context("Generated bundles must stay inside the build directory")?;
    ensure!(
        root.parent().is_some()
            && !relative.as_os_str().is_empty()
            && relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            && bundle
                .extension()
                .is_some_and(|extension| extension == "app"),
        "Expected a named .app below the build directory"
    );
    let mut path = root;
    for part in relative.components() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(metadata) => ensure!(
                metadata.is_dir(),
                "Bundle path is not a directory or contains a symlink: {}",
                path.display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("Cannot inspect generated bundle path"),
        }
    }
    Ok(path)
}

pub fn prepare(
    root: &Path,
    bundle: &Path,
    executable: &Path,
    plist: &Path,
    helpers: &[OsString],
) -> Result<()> {
    let bundle = build_bundle(root, bundle)?;
    let sources: Vec<_> = std::iter::once(executable)
        .chain(helpers.iter().map(Path::new))
        .collect();
    let mut names = HashSet::new();
    for source in &sources {
        let name = source.file_name().context("Executable has no file name")?;
        ensure!(names.insert(name), "Duplicate bundle executable name");
        ensure!(
            source.is_file(),
            "Missing bundle executable: {}",
            source.display()
        );
        ensure!(
            !source.starts_with(&bundle),
            "Bundle inputs cannot be inside staging"
        );
    }
    ensure!(
        plist.is_file() && !plist.starts_with(&bundle),
        "Missing or staged bundle metadata"
    );
    crate::command::ensure_children_stopped()?;
    if bundle.exists() {
        fs::remove_dir_all(&bundle).context("Cannot remove previous build staging bundle")?;
    }
    let executables = bundle.join("Contents/MacOS");
    fs::create_dir_all(&executables)?;
    for source in sources {
        fs::copy(source, executables.join(source.file_name().unwrap()))
            .with_context(|| format!("Cannot stage {}", source.display()))?;
    }
    fs::copy(plist, bundle.join("Contents/Info.plist"))?;
    Ok(())
}

pub fn publish(root: &Path, staged: &Path, destination: &Path) -> Result<()> {
    let staged = build_bundle(root, staged)?;
    let destination = build_bundle(root, destination)?;
    ensure!(
        !staged.starts_with(&destination) && !destination.starts_with(&staged),
        "Staging and output bundles must be separate"
    );
    ensure!(staged.is_dir(), "Staged bundle is missing");
    crate::command::ensure_children_stopped()?;
    // Independent build trees may publish concurrently; runtime owners are exclusive.
    let _locks = destination
        .ends_with("tiny-switcher.app")
        .then(|| {
            crate::installation::bundle_locks(
                "publishing the build bundle",
                tiny_switcher_common::shared_state_lock,
            )
        })
        .transpose()?;
    fs::create_dir_all(destination.parent().context("Bundle has no parent")?)?;
    crate::installation::replace(&staged, &destination, destination.exists())?;
    if staged.exists() {
        fs::remove_dir_all(&staged).context("Bundle published, but old bundle cleanup failed")?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/bundling.rs"]
mod tests;

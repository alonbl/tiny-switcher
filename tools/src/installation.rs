use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, Result, ensure};

use crate::checked_command as checked;

const BUNDLE_ID: &str = "local.tiny-switcher";

pub(crate) struct Stage(PathBuf);

impl Stage {
    pub(crate) fn new(prefix: &Path) -> Result<Self> {
        let mut name = CString::new(
            prefix
                .join(".tiny-switcher-install.XXXXXX")
                .as_os_str()
                .as_bytes(),
        )?
        .into_bytes_with_nul();
        ensure!(
            !unsafe { libc::mkdtemp(name.as_mut_ptr().cast()) }.is_null(),
            "Cannot create installation staging directory: {}",
            std::io::Error::last_os_error()
        );
        name.pop();
        Ok(Self(PathBuf::from(OsString::from_vec(name))))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    fn clean(&self) -> Result<()> {
        crate::command::ensure_children_stopped()
            .with_context(|| format!("Preserving {}", self.0.display()))?;
        match fs::remove_dir_all(&self.0) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| {
                format!(
                    "Cannot remove installation staging directory {}",
                    self.0.display()
                )
            }),
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Err(error) = self.clean() {
            eprintln!("tiny-switcher: {error:#}");
        }
    }
}

fn verify_identity(bundle: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(bundle)?;
    ensure!(
        metadata.is_dir(),
        "Bundle must be a directory, not a file or symlink"
    );
    let output = checked(
        Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", "Print :CFBundleIdentifier"])
            .arg(bundle.join("Contents/Info.plist")),
    )?;
    ensure!(
        std::str::from_utf8(&output.stdout)?.trim() == BUNDLE_ID,
        "Refusing to replace or install a bundle that is not tiny-switcher"
    );
    Ok(())
}

pub(crate) fn replace(staged: &Path, destination: &Path, replacing: bool) -> Result<()> {
    let source = CString::new(staged.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    // Swap keeps the previous bundle intact in staging until replacement succeeds.
    let flags = if replacing {
        libc::RENAME_SWAP
    } else {
        libc::RENAME_EXCL
    };
    ensure!(
        unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), flags) } == 0,
        "Cannot atomically install the app: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

pub(crate) fn bundle_locks(
    operation: &str,
    lock: fn(&str) -> Result<fs::File>,
) -> Result<(fs::File, fs::File)> {
    let instance =
        lock("instance.lock").with_context(|| format!("Quit tiny-switcher before {operation}"))?;
    let hotkeys = lock("hotkeys.lock").with_context(|| {
        format!("Wait for tiny-switcher's native shortcut restoration before {operation}")
    })?;
    Ok((instance, hotkeys))
}

pub fn install(source: &Path, prefix: &Path) -> Result<()> {
    crate::install_signal_handlers()?;
    let _locks = bundle_locks("installing", crate::state_lock)?;
    verify_identity(source).context("Invalid installation source")?;
    let source = source.canonicalize()?;
    fs::create_dir_all(prefix).context("Cannot create the installation directory")?;
    let prefix = prefix.canonicalize()?;
    let destination = prefix.join("tiny-switcher.app");
    ensure!(
        source != destination,
        "Source and installation destination are identical"
    );
    let replacing = match fs::symlink_metadata(&destination) {
        Ok(_) => {
            verify_identity(&destination).context("Invalid existing installation")?;
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error).context("Cannot inspect the existing installation"),
    };
    let stage = Stage::new(&prefix)?;
    let staged = stage.0.join("tiny-switcher.app");
    checked(Command::new("/usr/bin/ditto").arg(&source).arg(&staged))?;
    checked(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&staged),
    )
    .context("Staged app signature is invalid; existing installation was not changed")?;
    replace(&staged, &destination, replacing)?;
    stage
        .clean()
        .context("App installed, but staging cleanup failed")?;
    println!("Installed {}", destination.display());
    Ok(())
}

pub fn uninstall(prefix: &Path) -> Result<()> {
    crate::install_signal_handlers()?;
    let _locks = bundle_locks("uninstalling", crate::state_lock)?;
    uninstall_with(prefix, checked)
}

fn uninstall_with(
    prefix: &Path,
    mut execute: impl FnMut(&mut Command) -> Result<Output>,
) -> Result<()> {
    let prefix = prefix
        .canonicalize()
        .context("Installation directory is missing")?;
    let bundle = prefix.join("tiny-switcher.app");
    verify_identity(&bundle).context("Cannot identify the installed tiny-switcher bundle")?;
    execute(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&bundle),
    )
    .context("Installed app signature is invalid; nothing was removed")?;
    let stage = Stage::new(&prefix)?;
    let cleanup = execute(
        Command::new(bundle.join("Contents/MacOS/tiny-switcher-ui")).arg("--unregister-login-item"),
    )
    .context("Cannot unregister launch at login; app was not removed")?;
    ensure!(
        cleanup.stdout == b"LOGIN_ITEM_UNREGISTERED\n",
        "Installed app did not confirm login-item cleanup; \
         permissions and the app were not removed."
    );
    execute(Command::new("/usr/bin/tccutil").args(["reset", "All", BUNDLE_ID])).context(
        "Launch at login was disabled, but macOS permission reset failed. \
         The app was not removed. Review its permissions in System Settings; \
         never reset permissions for other apps.",
    )?;
    replace(&bundle, &stage.0.join("tiny-switcher.app"), false)
        .context("Permissions were reset, but the installed app could not be removed")?;
    stage
        .clean()
        .context("App unregistered and permissions reset, but staged bundle removal failed")?;
    println!(
        "Uninstalled {} and reset its macOS privacy permissions. \
         Signing identities and persistent lock files were preserved.",
        bundle.display()
    );
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/installation.rs"]
mod tests;

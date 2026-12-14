use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, Result, ensure};

use crate::checked_command as checked;

const BUNDLE_ID: &str = "local.tiny-switcher";

struct Stage(PathBuf);

impl Stage {
    fn new(prefix: &Path) -> Result<Self> {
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

    fn clean(&self) -> Result<()> {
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

fn replace(staged: &Path, destination: &Path, replacing: bool) -> Result<()> {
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

pub fn install(source: &Path, prefix: &Path) -> Result<()> {
    crate::install_signal_handlers()?;
    let _lock = crate::state_lock("instance.lock")
        .context("Quit tiny-switcher before installing; the running app will not be replaced")?;
    let _hotkeys = crate::state_lock("hotkeys.lock")
        .context("Wait for tiny-switcher's native shortcut restoration before installing")?;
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
    let _lock = crate::state_lock("instance.lock")
        .context("Quit tiny-switcher before uninstalling; the running app will not be removed")?;
    let _hotkeys = crate::state_lock("hotkeys.lock")
        .context("Wait for tiny-switcher's native shortcut restoration before uninstalling")?;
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
    let stage = Stage::new(&prefix)?;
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
mod tests {
    use std::os::unix::fs::symlink;
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    fn bundle_info() -> String {
        include_str!("../app/Info.plist.in")
            .replace("@VERSION@", crate::VERSION)
            .replace("@BUILD@", crate::BUILD)
            .replace("@GIT_REVISION@", "fixture")
    }

    #[test]
    fn installation_is_atomic_and_never_replaces_an_unexpected_destination() {
        let root = Stage::new(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("build")).unwrap();
        let staged = root.0.join("staged.app");
        let destination = root.0.join("installed.app");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("version"), "first").unwrap();
        replace(&staged, &destination, false).unwrap();
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("version"), "second").unwrap();
        assert!(replace(&staged, &destination, false).is_err());
        assert_eq!(
            fs::read_to_string(destination.join("version")).unwrap(),
            "first"
        );
        replace(&staged, &destination, true).unwrap();
        assert_eq!(
            fs::read_to_string(destination.join("version")).unwrap(),
            "second"
        );
        assert_eq!(fs::read_to_string(staged.join("version")).unwrap(), "first");
    }

    #[test]
    fn installation_rejects_foreign_bundles_and_symlinks() {
        let root = Stage::new(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("build")).unwrap();
        let bundle = root.0.join("test.app");
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        let plist = bundle_info();
        fs::write(bundle.join("Contents/Info.plist"), &plist).unwrap();
        verify_identity(&bundle).unwrap();
        let alias = root.0.join("alias.app");
        symlink(&bundle, &alias).unwrap();
        assert!(verify_identity(&alias).is_err());
        fs::write(
            bundle.join("Contents/Info.plist"),
            plist.replace("local.tiny-switcher", "local.other-application"),
        )
        .unwrap();
        assert!(verify_identity(&bundle).is_err());
    }

    #[test]
    fn uninstall_requires_confirmed_login_cleanup_and_app_scoped_permission_reset() {
        let root = Stage::new(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("build")).unwrap();
        let bundle = root.0.join("tiny-switcher.app");
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"), bundle_info()).unwrap();
        let mut commands = Vec::new();
        let result = uninstall_with(&root.0, |command| {
            let program = command.get_program().to_owned();
            let args: Vec<_> = command.get_args().map(|arg| arg.to_owned()).collect();
            commands.push((program.clone(), args.clone()));
            if program == "/usr/bin/tccutil" {
                assert_eq!(args, ["reset", "All", BUNDLE_ID]);
                anyhow::bail!("Fixture permission reset refused");
            }
            Ok(Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: b"LOGIN_ITEM_UNREGISTERED\n".to_vec(),
                stderr: Vec::new(),
            })
        });
        assert!(result.is_err());
        assert!(bundle.join("Contents/Info.plist").is_file());
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[1].1, ["--unregister-login-item"]);

        let mut requests = 0;
        assert!(
            uninstall_with(&root.0, |_| {
                requests += 1;
                Ok(Output {
                    status: std::process::ExitStatus::from_raw(0),
                    stdout: b"READY\n".to_vec(),
                    stderr: Vec::new(),
                })
            })
            .is_err()
        );
        assert_eq!(requests, 2);
        assert!(bundle.is_dir());

        uninstall_with(&root.0, |_| {
            Ok(Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: b"LOGIN_ITEM_UNREGISTERED\n".to_vec(),
                stderr: Vec::new(),
            })
        })
        .unwrap();
        assert!(!bundle.exists());
    }
}

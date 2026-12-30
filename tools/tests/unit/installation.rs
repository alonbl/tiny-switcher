use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;

use super::*;

fn bundle_info() -> String {
    include_str!("../../../switcher/app/Info.plist.in")
        .replace("@VERSION@", "0.0.0")
        .replace("@BUILD@", "0")
        .replace("@GIT_REVISION@", "fixture")
}

fn test_directory() -> PathBuf {
    std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY")
        .expect("Run tests through the CMake check target")
        .into()
}

#[test]
fn installation_is_atomic_and_never_replaces_an_unexpected_destination() {
    let root = Stage::new(&test_directory()).unwrap();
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
    let root = Stage::new(&test_directory()).unwrap();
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
fn uninstall_stops_before_login_or_permission_changes_if_staging_fails() {
    let root = Stage::new(&test_directory()).unwrap();
    let prefix = root.path().join("Applications");
    let bundle = prefix.join("tiny-switcher.app");
    fs::create_dir_all(bundle.join("Contents")).unwrap();
    fs::write(bundle.join("Contents/Info.plist"), bundle_info()).unwrap();
    let moved = root.path().join("moved");
    let error = uninstall_with(&prefix, |command| {
        assert_eq!(command.get_program(), "/usr/bin/codesign");
        fs::rename(&prefix, &moved)?;
        Ok(Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    })
    .unwrap_err();
    assert!(error.to_string().contains("staging directory"));
    assert!(moved.join("tiny-switcher.app").is_dir());
}

#[test]
fn uninstall_requires_confirmed_login_cleanup_and_app_scoped_permission_reset() {
    let root = Stage::new(&test_directory()).unwrap();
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
    assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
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

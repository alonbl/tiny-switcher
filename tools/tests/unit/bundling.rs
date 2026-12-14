use super::*;
use std::os::unix::fs::symlink;

#[test]
fn rebuilding_replaces_the_bundle_without_obsolete_files_or_partial_output() {
    let root: PathBuf = std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY")
        .unwrap()
        .into();
    let root = root.canonicalize().unwrap();
    let directory = root.join(format!("bundle-fixture-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let executable = directory.join("core");
    let helper = directory.join("helper");
    let plist = directory.join("Info.plist");
    fs::write(&executable, "core").unwrap();
    fs::write(&helper, "helper").unwrap();
    fs::write(&plist, "metadata").unwrap();
    let staged = directory.join("staging/test.app");
    let destination = directory.join("output/test.app");
    prepare(
        &root,
        &staged,
        &executable,
        &plist,
        &[helper.clone().into()],
    )
    .unwrap();
    publish(&root, &staged, &destination).unwrap();
    fs::write(destination.join("Contents/obsolete-resource"), "old").unwrap();
    assert!(prepare(&root, &staged, &directory.join("missing"), &plist, &[]).is_err());
    assert!(destination.join("Contents/MacOS/helper").is_file());
    prepare(&root, &staged, &executable, &plist, &[]).unwrap();
    assert!(destination.join("Contents/MacOS/helper").is_file());
    publish(&root, &staged, &destination).unwrap();
    assert!(!destination.join("Contents/MacOS/helper").exists());
    assert!(!destination.join("Contents/obsolete-resource").exists());
    assert_eq!(
        fs::read_to_string(destination.join("Contents/MacOS/core")).unwrap(),
        "core"
    );
    assert!(
        prepare(
            &root,
            &staged,
            &executable,
            &plist,
            &[executable.clone().into()]
        )
        .is_err()
    );
    assert!(publish(&root, &destination, &destination).is_err());
    let alias = directory.join("alias");
    symlink(destination.parent().unwrap(), &alias).unwrap();
    assert!(build_bundle(&root, &alias.join("test.app")).is_err());
    assert!(build_bundle(&root, &root.join("../escape.app")).is_err());
    assert!(build_bundle(&root, &root).is_err());
    assert!(build_bundle(&root, &PathBuf::from("/tmp/foreign.app")).is_err());
    fs::remove_dir_all(directory).unwrap();
}

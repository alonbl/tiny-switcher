use std::path::Path;

pub(crate) struct ProcessDirectory(tempfile::TempDir);

pub(crate) fn test_directory() -> tempfile::TempDir {
    let root = std::env::var_os("TINY_SWITCHER_TEST_DIRECTORY")
        .expect("Run through the CMake check target");
    tempfile::tempdir_in(root).unwrap()
}

impl ProcessDirectory {
    pub(crate) fn new() -> Self {
        Self(test_directory())
    }

    pub(crate) fn release(&self) {
        std::fs::write(self.join("release"), b"release").unwrap();
    }
}

impl std::ops::Deref for ProcessDirectory {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.0.path()
    }
}

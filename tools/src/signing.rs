use std::collections::BTreeSet;
use std::ffi::{CStr, OsString};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};

use crate::checked_command as checked;

const NAME: &str = "tiny-switcher Development";
const OPENSSL: &str = "/usr/bin/openssl";
const SECURITY: &str = "/usr/bin/security";

fn identity_hash(output: &str) -> Result<Option<String>> {
    let mut hashes = BTreeSet::new();
    for line in output.lines() {
        let Some((prefix, label)) = line.trim().split_once('"') else {
            continue;
        };
        if label.split_once('"').map(|(name, _)| name) != Some(NAME) {
            continue;
        }
        let hash = prefix
            .split_whitespace()
            .last()
            .context("Missing signing identity hash")?;
        ensure!(
            hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid signing identity hash"
        );
        hashes.insert(hash.to_ascii_uppercase());
    }
    ensure!(
        hashes.len() <= 1,
        "Multiple identities named {NAME}; resolve the duplicate in Keychain Access"
    );
    Ok(hashes.pop_first())
}

fn find_identity(keychain: &Path, valid_only: bool) -> Result<Option<String>> {
    let mut command = Command::new(SECURITY);
    command.args(["find-identity", "-p", "codesigning"]);
    if valid_only {
        command.arg("-v");
    }
    let output = checked(command.arg(keychain))?;
    identity_hash(std::str::from_utf8(&output.stdout)?)
}

struct Material {
    directory: PathBuf,
}

impl Material {
    fn new() -> Result<Self> {
        // Do not honor TMPDIR: it may point into the checkout.
        let mut template = b"/private/tmp/tiny-switcher-signing.XXXXXX\0".to_vec();
        let directory = unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) };
        ensure!(
            !directory.is_null(),
            "Cannot create private signing directory: {}",
            std::io::Error::last_os_error()
        );
        let directory = unsafe { CStr::from_ptr(directory) }.to_str()?;
        Ok(Self {
            directory: PathBuf::from(directory),
        })
    }

    fn file(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    fn generate(&self) -> Result<()> {
        fs::write(
            self.file("openssl.cnf"),
            format!("[req]\ndistinguished_name=subject\nprompt=no\n[subject]\nCN={NAME}\n"),
        )
        .context("Cannot write signing certificate configuration")?;
        checked(
            Command::new(OPENSSL)
                .args(["req", "-batch", "-config"])
                .arg(self.file("openssl.cnf"))
                .args([
                    "-x509",
                    "-newkey",
                    "rsa:3072",
                    "-sha256",
                    "-nodes",
                    "-days",
                    "3650",
                    "-addext",
                    "basicConstraints=critical,CA:FALSE",
                    "-addext",
                    "keyUsage=critical,digitalSignature",
                    "-addext",
                    "extendedKeyUsage=critical,codeSigning",
                    "-keyout",
                ])
                .arg(self.file("identity.key"))
                .arg("-out")
                .arg(self.file("identity.crt")),
        )?;
        // Keychain's OpenSSL importer expects traditional RSA PEM, not PKCS#8.
        checked(
            Command::new(OPENSSL)
                .args(["rsa", "-in"])
                .arg(self.file("identity.key"))
                .arg("-out")
                .arg(self.file("identity-rsa.key")),
        )?;
        Ok(())
    }

    fn clean(&self) -> Result<()> {
        crate::command::ensure_children_stopped()
            .with_context(|| format!("Preserving {}", self.directory.display()))?;
        let mut errors = Vec::new();
        for name in [
            "identity.key",
            "identity-rsa.key",
            "identity.crt",
            "identity.p12",
            "password",
            "openssl.cnf",
        ] {
            match fs::remove_file(self.file(name)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => errors.push(format!("{name}: {error}")),
            }
        }
        if let Err(error) = fs::remove_dir(&self.directory)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            errors.push(error.to_string());
        }
        ensure!(
            errors.is_empty(),
            "Cannot clean signing material in {}: {}",
            self.directory.display(),
            errors.join("; ")
        );
        Ok(())
    }
}

impl Drop for Material {
    fn drop(&mut self) {
        if let Err(error) = self.clean() {
            eprintln!("tiny-switcher: signing cleanup failed: {error:#}");
        }
    }
}

fn signing_lock() -> Result<fs::File> {
    crate::install_signal_handlers()?;
    crate::state_lock("signing.lock")
}

fn private_path(path: &Path, directory: bool) -> Result<()> {
    let metadata = fs::symlink_metadata(path).with_context(|| {
        format!(
            "Cannot read {}; run create-signing-p12 first",
            path.display()
        )
    })?;
    let mode = if directory { 0o700 } else { 0o600 };
    let valid_type = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file() && metadata.nlink() == 1
    };
    ensure!(
        metadata.uid() == unsafe { libc::getuid() }
            && metadata.mode() & 0o777 == mode
            && valid_type,
        "{} must be an owner-only {} owned by the current user, not a link",
        path.display(),
        if directory {
            "directory (0700)"
        } else {
            "file (0600)"
        }
    );
    Ok(())
}

fn password_argument(directory: &Path) -> OsString {
    let mut argument = OsString::from("file:");
    argument.push(directory.join("password"));
    argument
}

fn private_copy(source: &Path, destination: &Path) -> Result<()> {
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(destination)?;
    std::io::copy(&mut fs::File::open(source)?, &mut output)?;
    output.sync_all()?;
    Ok(())
}

fn prepare_p12(directory: &Path) -> Result<(bool, String)> {
    match fs::symlink_metadata(directory) {
        Ok(_) => private_path(directory, true)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(0o700).create(directory)?;
        }
        Err(error) => return Err(error).context("Cannot inspect the signing directory"),
    }
    let p12 = directory.join("identity.p12");
    let password = directory.join("password");
    if p12.try_exists()? || password.try_exists()? {
        private_path(&p12, false)?;
        private_path(&password, false)?;
        return Ok((false, validate_p12(directory)?));
    }
    ensure!(
        fs::read_dir(directory)?.next().is_none(),
        "Refusing to create an identity in a nonempty signing directory"
    );
    let material = Material::new()?;
    material.generate()?;
    let random = checked(Command::new(OPENSSL).args(["rand", "-hex", "32"]))?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(material.file("password"))?;
    file.write_all(&random.stdout)?;
    file.sync_all()?;
    checked(
        Command::new(OPENSSL)
            .args([
                "pkcs12", "-export", "-descert", "-macalg", "sha256", "-name", NAME, "-inkey",
            ])
            .arg(material.file("identity.key"))
            .arg("-in")
            .arg(material.file("identity.crt"))
            .arg("-passout")
            .arg(password_argument(&material.directory))
            .arg("-out")
            .arg(material.file("identity.p12")),
    )?;
    let stage =
        crate::installation::Stage::new(directory.parent().context("Missing signing parent")?)?;
    let pair = stage.path().join("signing");
    fs::DirBuilder::new().mode(0o700).create(&pair)?;
    for name in ["password", "identity.p12"] {
        private_copy(&material.file(name), &pair.join(name))?;
    }
    material.clean()?;
    let hash = validate_p12(&pair)?;
    // A directory rename replaces only an empty directory, never an existing pair.
    fs::rename(&pair, directory).context("Cannot publish the local signing identity")?;
    Ok((true, hash))
}

struct TemporaryKeychain {
    path: PathBuf,
    active: bool,
}

impl TemporaryKeychain {
    fn import(directory: &Path, material: &Material) -> Result<Self> {
        private_path(directory, true)?;
        private_path(&directory.join("identity.p12"), false)?;
        private_path(&directory.join("password"), false)?;
        for (option, output) in [("-nokeys", "identity.crt"), ("-nocerts", "identity.key")] {
            checked(
                Command::new(OPENSSL)
                    .args(["pkcs12", "-in"])
                    .arg(directory.join("identity.p12"))
                    .args([option, "-nodes", "-passin"])
                    .arg(password_argument(directory))
                    .arg("-out")
                    .arg(material.file(output)),
            )
            .context("Cannot decrypt the local P12; existing signing files were not replaced")?;
        }
        checked(
            Command::new(OPENSSL)
                .args(["x509", "-checkend", "0", "-noout", "-in"])
                .arg(material.file("identity.crt")),
        )
        .context("The local signing certificate has expired; existing files were preserved")?;
        checked(
            Command::new(OPENSSL)
                .args(["rsa", "-in"])
                .arg(material.file("identity.key"))
                .arg("-out")
                .arg(material.file("identity-rsa.key")),
        )?;
        let random = checked(Command::new(OPENSSL).args(["rand", "-hex", "32"]))?;
        let password = std::str::from_utf8(&random.stdout)?.trim();
        let keychain = Self {
            path: material.file("identity.keychain-db"),
            active: true,
        };
        checked(
            Command::new(SECURITY)
                .args(["create-keychain", "-p", password])
                .arg(&keychain.path),
        )?;
        checked(
            Command::new(SECURITY)
                .args(["set-keychain-settings", "-lut", "3600"])
                .arg(&keychain.path),
        )?;
        checked(
            Command::new(SECURITY)
                .args(["unlock-keychain", "-p", password])
                .arg(&keychain.path),
        )?;
        for file in ["identity-rsa.key", "identity.crt"] {
            checked(
                Command::new(SECURITY)
                    .arg("import")
                    .arg(material.file(file))
                    .arg("-k")
                    .arg(&keychain.path)
                    .args(["-x", "-T", "/usr/bin/codesign"]),
            )?;
        }
        checked(
            Command::new(SECURITY)
                .args([
                    "set-key-partition-list",
                    "-S",
                    "apple-tool:,apple:",
                    "-s",
                    "-t",
                    "private",
                    "-k",
                    password,
                ])
                .arg(&keychain.path),
        )?;
        Ok(keychain)
    }

    fn clean(&mut self) -> Result<()> {
        crate::command::ensure_children_stopped()
            .with_context(|| format!("Preserving {}", self.path.display()))?;
        if self.active && self.path.try_exists()? {
            // Cleanup must still run after a termination signal.
            crate::command::checked_cleanup(
                Command::new(SECURITY)
                    .arg("delete-keychain")
                    .arg(&self.path),
            )
            .context("Cannot delete the temporary signing Keychain")?;
        }
        self.active = false;
        Ok(())
    }
}

impl Drop for TemporaryKeychain {
    fn drop(&mut self) {
        if let Err(error) = self.clean() {
            eprintln!("tiny-switcher: signing cleanup failed: {error:#}");
        }
    }
}

fn validate_p12(directory: &Path) -> Result<String> {
    let material = Material::new()?;
    let mut keychain = TemporaryKeychain::import(directory, &material)?;
    let hash = find_identity(&keychain.path, false)?
        .context("P12 does not contain a unique tiny-switcher Development signing identity")?;
    keychain.clean()?;
    material.clean()?;
    Ok(hash)
}

pub fn create_p12(directory: &Path) -> Result<()> {
    let _lock = signing_lock()?;
    let (created, hash) = prepare_p12(directory)?;
    println!(
        "{} local signing identity in {} ({hash}); make clean preserves it.",
        if created { "Created" } else { "Reusing" },
        directory.display()
    );
    Ok(())
}

fn sign_command(keychain: &Path, hash: &str, path: &Path) -> Command {
    let mut command = Command::new("/usr/bin/codesign");
    // Without the hardened runtime, any local process can load code into the app
    // through DYLD_INSERT_LIBRARIES and use the permissions granted to it.
    command
        .args(["--force", "--options", "runtime", "--keychain"])
        .arg(keychain)
        .args(["--sign", hash])
        .arg(path);
    command
}

pub fn verify_runtime(path: &Path) -> Result<()> {
    let output = checked(
        Command::new("/usr/bin/codesign")
            .args(["--display", "--verbose=2"])
            .arg(path),
    )?;
    let details = String::from_utf8_lossy(&output.stderr);
    let flags = details
        .lines()
        .find(|line| line.starts_with("CodeDirectory "))
        .and_then(|line| line.split_once(" flags="))
        .and_then(|(_, field)| field.split_once('('))
        .and_then(|(_, list)| list.split_once(')'));
    ensure!(
        flags.is_some_and(|(list, _)| list.split(',').any(|flag| flag == "runtime")),
        "{} lacks a hardened runtime signature: {details}",
        path.display()
    );
    Ok(())
}

pub fn sign_bundle(directory: &Path, bundle: &Path, helpers: &[OsString]) -> Result<()> {
    let mut paths = Vec::new();
    for helper in helpers {
        ensure!(
            Path::new(helper).components().count() == 1
                && matches!(
                    Path::new(helper).components().next(),
                    Some(std::path::Component::Normal(_))
                ),
            "Signing helper names must name executables directly inside Contents/MacOS"
        );
        paths.push(bundle.join("Contents/MacOS").join(helper));
    }
    paths.push(bundle.to_path_buf());
    let _lock = signing_lock()?;
    let material = Material::new()?;
    let mut keychain = TemporaryKeychain::import(directory, &material)?;
    let hash = find_identity(&keychain.path, false)?
        .context("Local signing identity is missing; run create-signing-p12 first")?;
    for path in paths {
        checked(&mut sign_command(&keychain.path, &hash, &path))?;
    }
    checked(
        Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(bundle),
    )?;
    keychain.clean()?;
    material.clean()?;
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/signing.rs"]
mod tests;

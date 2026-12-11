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

fn prepare_p12(directory: &Path) -> Result<bool> {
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
        return Ok(false);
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
    private_copy(&material.file("password"), &password)?;
    private_copy(&material.file("identity.p12"), &p12)?;
    material.clean()?;
    Ok(true)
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
        if self.active && self.path.try_exists()? {
            // Cleanup must still run after a termination signal.
            let output = Command::new(SECURITY)
                .arg("delete-keychain")
                .arg(&self.path)
                .output()
                .context("Cannot delete the temporary signing Keychain")?;
            ensure!(
                output.status.success(),
                "Cannot delete temporary signing Keychain {}: {}",
                self.path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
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

pub fn create_p12(directory: &Path) -> Result<()> {
    let _lock = signing_lock()?;
    let created = prepare_p12(directory)?;
    let material = Material::new()?;
    let mut keychain = TemporaryKeychain::import(directory, &material)?;
    let hash = find_identity(&keychain.path, false)?
        .context("P12 does not contain a unique tiny-switcher Development signing identity")?;
    keychain.clean()?;
    material.clean()?;
    println!(
        "{} local signing identity in {} ({hash}); make clean preserves it.",
        if created { "Created" } else { "Reusing" },
        directory.display()
    );
    Ok(())
}

pub fn sign_bundle(directory: &Path, bundle: &Path) -> Result<()> {
    let _lock = signing_lock()?;
    let material = Material::new()?;
    let mut keychain = TemporaryKeychain::import(directory, &material)?;
    let hash = find_identity(&keychain.path, false)?
        .context("Local signing identity is missing; run create-signing-p12 first")?;
    for path in [
        bundle.join("Contents/MacOS/tiny-switcher-ui"),
        bundle.to_path_buf(),
    ] {
        checked(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--keychain"])
                .arg(&keychain.path)
                .args(["--sign", &hash])
                .arg(path),
        )?;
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
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn local_p12_signs_without_trust_and_preserves_private_credentials() {
        let material = Material::new().unwrap();
        let directory = material.file("saved identity");
        assert!(prepare_p12(&directory).unwrap());
        private_path(&directory, true).unwrap();
        for name in ["identity.p12", "password"] {
            private_path(&directory.join(name), false).unwrap();
        }
        let inode = fs::metadata(directory.join("identity.p12")).unwrap().ino();
        assert!(!prepare_p12(&directory).unwrap());
        assert_eq!(
            fs::metadata(directory.join("identity.p12")).unwrap().ino(),
            inode
        );
        let path;
        let signing_result;
        {
            let mut keychain = TemporaryKeychain::import(&directory, &material).unwrap();
            path = keychain.path.clone();
            let hash = find_identity(&path, false).unwrap().unwrap();
            assert!(find_identity(&path, true).unwrap().is_none());
            let fixture = material.file("signing-fixture");
            fs::copy(std::env::current_exe().unwrap(), &fixture).unwrap();
            signing_result = checked(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--keychain"])
                    .arg(&path)
                    .args(["--sign", &hash])
                    .arg(&fixture),
            )
            .and_then(|_| {
                checked(
                    Command::new("/usr/bin/codesign")
                        .args(["--verify", "--strict"])
                        .arg(&fixture),
                )
            });
            fs::remove_file(fixture).unwrap();
            keychain.clean().unwrap();
        }
        assert!(!path.exists());
        fs::set_permissions(
            directory.join("password"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert!(TemporaryKeychain::import(&directory, &material).is_err());
        assert!(prepare_p12(&directory).is_err());
        assert_eq!(
            fs::metadata(directory.join("identity.p12")).unwrap().ino(),
            inode
        );
        fs::remove_file(directory.join("password")).unwrap();
        assert!(prepare_p12(&directory).is_err());
        fs::remove_file(directory.join("identity.p12")).unwrap();
        fs::remove_dir(directory).unwrap();
        signing_result.unwrap();
    }

    #[test]
    fn local_signing_rejects_symlinked_credentials() {
        let material = Material::new().unwrap();
        let directory = material.file("saved");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .unwrap();
        fs::write(material.file("password"), "fixture").unwrap();
        std::os::unix::fs::symlink(material.file("password"), directory.join("password")).unwrap();
        assert!(prepare_p12(&directory).is_err());
        fs::remove_file(directory.join("password")).unwrap();
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn identity_lookup_requires_an_exact_unique_name_and_supports_invalid_identities() {
        let hash = "0123456789ABCDEF0123456789ABCDEF01234567";
        let matching = format!("  1) {hash} \"{NAME}\"\n");
        assert_eq!(identity_hash(&matching).unwrap(), Some(hash.to_owned()));
        assert_eq!(
            identity_hash(&format!(
                "1) {hash} \"{NAME} old\"\n0 valid identities found"
            ))
            .unwrap(),
            None
        );
        assert_eq!(
            identity_hash(&matching.repeat(2)).unwrap(),
            Some(hash.to_owned())
        );
        assert_eq!(
            identity_hash(&format!("1) {hash} \"{NAME}\" (CSSMERR_TP_CERT_EXPIRED)")).unwrap(),
            Some(hash.to_owned())
        );
        let other = "1123456789ABCDEF0123456789ABCDEF01234567";
        assert!(identity_hash(&format!("{matching}2) {other} \"{NAME}\"")).is_err());
        assert!(identity_hash(&format!("1) invalid \"{NAME}\"")).is_err());
    }

    #[test]
    fn certificate_is_code_signing_only_and_temporary_material_is_private() {
        let directory;
        {
            let material = Material::new().unwrap();
            directory = material.directory.clone();
            assert!(!directory.starts_with(env!("CARGO_MANIFEST_DIR")));
            assert_eq!(
                fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
            material.generate().unwrap();
            let output = checked(
                Command::new(OPENSSL)
                    .args(["x509", "-noout", "-text", "-in"])
                    .arg(material.file("identity.crt")),
            )
            .unwrap();
            let certificate = std::str::from_utf8(&output.stdout).unwrap();
            assert!(certificate.contains("CA:FALSE"));
            assert!(certificate.contains("Digital Signature"));
            assert!(certificate.contains("Code Signing"));
            assert!(!certificate.contains("TLS Web"));
        }
        assert!(!directory.exists());
    }
}

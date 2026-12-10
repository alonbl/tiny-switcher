use std::collections::BTreeSet;
use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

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

fn default_keychain() -> Result<PathBuf> {
    let output = checked(Command::new(SECURITY).args(["default-keychain", "-d", "user"]))?;
    let keychain = std::str::from_utf8(&output.stdout)?.trim();
    let keychain = keychain
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .context("Cannot read the user's default Keychain path")?;
    let keychain = PathBuf::from(keychain);
    ensure!(keychain.is_file(), "Default Keychain does not exist");
    Ok(keychain)
}

fn certificate_exists(keychain: &Path) -> Result<bool> {
    let existing = Command::new(SECURITY)
        .args(["find-certificate", "-c", NAME])
        .arg(keychain)
        .output()
        .context("Cannot check for an existing certificate")?;
    if existing.status.success() {
        return Ok(true);
    }
    // security returns errSecItemNotFound (-25300) modulo 256.
    ensure!(
        existing.status.code() == Some(44),
        "Cannot search the Keychain: {}",
        String::from_utf8_lossy(&existing.stderr).trim()
    );
    Ok(false)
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

pub fn create() -> Result<()> {
    let _lock = signing_lock()?;
    let path = default_keychain()?;
    let keychain = path.as_path();
    if let Some(hash) = find_identity(keychain, true)? {
        println!("Using existing signing identity: {NAME} ({hash})");
        return Ok(());
    }
    if certificate_exists(keychain)? {
        bail!(
            "A certificate named {NAME} already exists without a unique valid signing identity. \
             Resolve its trust/private-key problem in Keychain Access; no replacement was created."
        );
    }
    let material = Material::new()?;
    material.generate()?;
    eprintln!(
        "tiny-switcher: importing {NAME} into the user's default Keychain and trusting it \
         for code signing only. Approve any macOS Keychain prompts to continue."
    );
    checked(
        Command::new(SECURITY)
            .arg("import")
            .arg(material.file("identity-rsa.key"))
            .arg("-k")
            .arg(keychain)
            .args([
                "-f",
                "openssl",
                "-t",
                "priv",
                "-x",
                "-T",
                "/usr/bin/codesign",
            ]),
    )?;
    checked(
        Command::new(SECURITY)
            .args([
                "add-trusted-cert",
                "-r",
                "trustRoot",
                "-p",
                "codeSign",
                "-k",
            ])
            .arg(keychain)
            .arg(material.file("identity.crt")),
    )
    .context(
        "Certificate imported; finish code-signing trust in Keychain Access before retrying",
    )?;
    let hash = find_identity(keychain, true)?
        .context("Certificate imported but no valid code-signing identity was found")?;
    material.clean()?;
    println!("Created signing identity: {NAME} ({hash})");
    Ok(())
}

pub fn delete() -> Result<()> {
    let _instance = crate::state_lock("instance.lock")
        .context("Quit tiny-switcher before deleting its development signing identity")?;
    let _lock = signing_lock()?;
    let keychain = default_keychain()?;
    let Some(hash) = find_identity(&keychain, false)? else {
        ensure!(
            !certificate_exists(&keychain)?,
            "A matching certificate exists without a signing identity. \
             Remove the orphan certificate and its trust in Keychain Access."
        );
        println!("No {NAME} signing identity is present in the default user Keychain.");
        return Ok(());
    };
    eprintln!("tiny-switcher: deleting {NAME} ({hash}), its private key and user trust.");
    checked(
        Command::new(SECURITY)
            .args(["delete-identity", "-Z", &hash, "-t"])
            .arg(&keychain),
    )?;
    ensure!(
        find_identity(&keychain, false)?.is_none() && !certificate_exists(&keychain)?,
        "A matching signing identity or certificate remains; review Keychain Access"
    );
    println!("Deleted {NAME}, its private key and user trust; custom identities were not changed.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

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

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
        signing_result = checked(&mut sign_command(&path, &hash, &fixture))
            .and_then(|_| {
                checked(
                    Command::new("/usr/bin/codesign")
                        .args(["--verify", "--strict"])
                        .arg(&fixture),
                )
            })
            .and_then(|_| verify_runtime(&fixture));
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
fn ad_hoc_signature_requires_explicit_hardened_runtime() {
    let material = Material::new().unwrap();
    let fixture = material.file("signing-fixture");
    fs::copy(std::env::current_exe().unwrap(), &fixture).unwrap();
    for (options, hardened) in [("0", false), ("runtime", true)] {
        checked(
            Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-", "--options", options])
                .arg(&fixture),
        )
        .unwrap();
        assert_eq!(verify_runtime(&fixture).is_ok(), hardened);
    }
    fs::remove_file(fixture).unwrap();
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
        assert!(!directory.starts_with(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()));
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

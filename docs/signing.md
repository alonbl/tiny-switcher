# Development signing and installation

[Development guide](../DEVELOPMENT.md)

## Development signing

The local identity is named **tiny-switcher Development**. Keep the encrypted
P12 and its password private: anyone with both can use the signing key.
`cmake --build build --target clean` preserves them. Deleting the build directory
or using `git clean -dxff` does not; back up the pair securely beforehand.

To select an existing Keychain identity by name or fingerprint:

```bash
cmake -S . -B build -DSIGNING_IDENTITY="<identity name or certificate hash>"
```

To select the default local P12:

```bash
cmake -S . -B build -U SIGNING_IDENTITY -U SIGNING_KEYCHAIN
```

`SIGNING_IDENTITY=-` explicitly selects ad-hoc signing, which can invalidate
permission grants after rebuilds. Changing signing identities can also require
renewed permission approval.

Every signing path enables the hardened runtime, so other local processes cannot
load code into the app and use its permissions. Packaging checks the signed
CodeDirectory runtime flag on the primary executable and each helper before
publishing and on every verification of the final bundle.

The explicit `create-signing-p12` CMake target runs the build-only Rust utility.
It generates an RSA code-signing identity and an encrypted P12 using system
OpenSSL, saving `identity.p12` and its random password in the build directory's
owner-only `signing/` directory. New pairs are validated in staging and
published together by directory rename. Both files are `0600`; symlinks, hard-linked files,
foreign owners and permissive modes are rejected. Existing credentials are reused,
not rotated. These persistent credentials are inputs, not CMake outputs or
byproducts, so the clean target preserves them.

An empty `SIGNING_IDENTITY` selects the local P12 and its temporary Keychain.
An explicit identity name or fingerprint selects direct Keychain signing;
`SIGNING_KEYCHAIN` can restrict that lookup to a specific Keychain. Without that
override, direct signing uses the normal Keychain search list.
`SIGNING_IDENTITY=-` selects ad-hoc signing. CMake caches these settings.

CMake invokes `tiny-switcher-tools --sign-bundle` for local P12 signing, passing
the bundle and any nested helper executables explicitly. A held
signing lock serializes setup and signing. OpenSSL reads the P12 password from
its protected file, not argv. Decrypted keys exist only in a private temporary
directory outside the checkout. Each operation creates a randomly passworded
temporary Keychain, imports non-extractable key material, authorizes Apple signing
tools and deletes the Keychain afterward, including on failure. Setup and builds
never modify user/system trust or invoke `sudo`. Identity selection does not use
`find-identity -v`: self-signed certificates need not be trusted to sign or verify
code integrity. Expired certificates are rejected. Setup depends only on the
unsigned build utility and needs no app permissions.

Packaging tracks the Rust/Swift binaries, bundle metadata, signing identity and
build configuration as inputs. Unchanged bundles are not re-signed; the `app`
target still verifies their signatures on every build. Swift configuration
changes also invalidate its compiled output, and Rust checks use the selected
Debug/Release profile.
Rebuilds assemble a fresh staging bundle, sign and verify it, then atomically
replace the output bundle. Removed helpers/resources cannot survive a rebuild,
and a failed staging/signing operation preserves the previous output.
Generated bundles, including `OUTPUT_ROOT`, must remain under the configured
build directory; staging rejects symlinked paths. Use installation targets for
destinations outside the build directory.

## Installation and login startup

The CMake `install` target defaults to `~/Applications`; `CMAKE_INSTALL_PREFIX`
can override the destination. Its generated install script calls the Rust
installer, which holds the same instance lock as the app while installing.
It checks bundle identity, copies to a private sibling staging directory with
`ditto`, verifies the signature and atomically renames or swaps the bundle.
A failed copy or signature check leaves the previous installation intact.
`run` opens only the installed bundle and has no build dependency.

The Swift menu uses `SMAppService.mainApp` to register or unregister launch at
login. Nothing registers automatically. Menu state is refreshed from macOS
when opened, including pending approval and external settings changes; errors
are shown instead of treating registration requests as successful launches.
No LaunchAgent files or separate startup preference are maintained.
For `mainApp`, `.notFound` can mean no login-item record has ever existed:
it permits an explicit first registration and requires no unregistration.

`uninstall` holds the instance lock and verifies the installed bundle before
running its UI helper in a setup-only login-item cleanup mode. The helper must
confirm that registration is absent before the utility runs the app-scoped
`tccutil reset All local.tiny-switcher` and removes the bundle. Cleanup failures
preserve the installation; persistent lock inodes are never unlinked.

Build-utility subprocesses use nonblocking stdout/stderr with a 1 MiB limit
per stream and a two-minute deadline. Cancellation or timeout requests SIGTERM
and waits up to two seconds for confirmed exit, without force-killing.
Unconfirmed exit reports the owned PID and preserves temporary files and
Keychains; wait for that process to exit before retrying. Keychain cleanup
still runs after cancellation, with its own 30-second deadline.

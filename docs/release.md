# Release maintenance

[Development guide](../DEVELOPMENT.md)

## Versioning

Edit `TINY_SWITCHER_VERSION` and `TINY_SWITCHER_BUILD` in `version.cmake`.
The version is numeric `major.minor.patch`; the build number is a separate
numeric value, incremented for a new build you intend to distribute.
CMake supplies both to Rust, the menu and the app bundle, and reconfigures
automatically when `version.cmake` changes.

CMake injects these values into Cargo's environment; Rust embeds them with
`env!`, which Cargo tracks for recompilation when either value changes.
Cargo's package version defaults to `0.0.0` for this unpublished application;
it is not the product version. Product-version changes do not require editing
package manifests or `Cargo.lock`.

The `build-info` target combines the same version/build values with the current
Git commit and tracked worktree state on every build, including after commits
made without reconfiguring CMake. It generates the Swift build information and
`Info.plist`, rewriting them only when their contents change so unchanged
builds do not recompile or re-sign.

## CI signing and artifacts

`.github/workflows/check.yml` runs the CMake `check-all` target for pull requests
in separate Debug and Release jobs,
using the same macOS/Xcode toolchain as the signed build and ad-hoc signing.
It has read-only repository permissions, does not use the signing environment
or its credentials, and does not publish artifacts. New commits cancel an
older check run for the same PR. These checks do not exercise live permission
grants or replace interactive acceptance.

PR checks run ShellCheck and actionlint and exercise release ordering, signed
artifact selection, ZIP validation and cask generation with Ruby fixtures.
Run `ruby .github/scripts/prepare-cask-test.rb` to test release preparation
without publishing. In both profiles, `incremental-check`
applies staged and unstaged tracked changes to a disposable clone of HEAD
(untracked files are excluded), injects markers at the unique
`// tiny-switcher: incremental-check` comment inside each Rust core and Swift UI
entry point, verifies the affected
packaged executables and checks that an unchanged rebuild preserves binaries
and signatures. `package-check` extracts the configured ZIP in a private
directory, compares it with the built bundle and verifies signatures,
architectures, versions and deployment targets. Dependabot
proposes weekly Cargo and Actions updates for review.

The executable-loading job builds with Xcode 26.3 on macOS 15, the oldest available
GitHub-hosted Apple Silicon image. It runs the Swift checks and uses the
build-only `compatibility-check` fixture to verify that
each packaged executable reaches argument validation without starting normal
operation. The macOS 14 deployment floor still needs manual runtime testing.

`.github/workflows/build-artifacts.yml` builds Release artifacts on GitHub-hosted
Apple Silicon macOS 27 runners using Xcode 27.2. Pushes to `master` and manual
default-branch runs build and sign the application once. It does not sign pull
requests, other branches, or tags. The separate `.github/workflows/release.yml`
workflow runs on release tags matching `vVERSION-BUILD`. Its Ubuntu publishing
job checks all API pages for the newest successful `build-artifacts.yml`
default-branch run for the exact tagged commit. Its latest attempt must have
exactly one matching, unexpired artifact. There is no fallback to an older run.

Create a GitHub environment named **`signing`** with deployment rules allowing
the `master` branch and tags matching `v*`. Required reviewers, if configured,
still require human approval; fully automatic publishing requires environment
rules that permit these runs without approval. Add this environment variable
and secret:

| Name                   | Storage  | Value                                             |
| ---------------------- | -------- | ------------------------------------------------- |
| `SIGNING_P12_BASE64`    | Variable | Encrypted P12 (certificate + private key) in base64 |
| `SIGNING_P12_PASSWORD`  | Secret   | Strong, unique password protecting that P12        |

The P12 contains both the certificate and its private key, not just a public
certificate. Variables are not secret or automatically masked in logs:
the P12's encryption and strong password protect the key. Base64 is only an
encoding, not encryption.

Create a dedicated **self-signed code-signing identity** for CI, without an
Apple Developer ID or provisioning profile:

```bash
cmake -S . -B build/ci-signing &&
cmake --build build/ci-signing --target create-signing-p12
```

Copy the encrypted P12 into the `SIGNING_P12_BASE64` environment variable without
printing it:

```bash
base64 -i build/ci-signing/signing/identity.p12 | pbcopy
```

After saving that variable, copy the password into the `SIGNING_P12_PASSWORD`
environment secret:

```bash
tr -d '\n' < build/ci-signing/signing/password | pbcopy
```

Clear the clipboard afterward. Never commit the P12, password or private key.
Keep a secure backup of both files outside the checkout before deleting build
outputs. Reuse the CI identity across runs. Recipients need neither the private
key nor its password.

The build job imports the P12 into a randomly password-protected temporary
Keychain under `RUNNER_TEMP`. Access is granted to Apple's signing tools for
that Keychain only, allowing noninteractive signing. No user/system trust entry
or `sudo` is needed. Strict signature verification checks code integrity, not
Apple notarization or Gatekeeper approval. The workflow removes the temporary
Keychain and certificate files even after failure.

CMake receives the certificate fingerprint as `SIGNING_IDENTITY` and the isolated
Keychain as `SIGNING_KEYCHAIN`, selecting direct signing with the imported CI
identity rather than local P12 setup. The `check` target compiles and tests Rust
and Swift and signs/verifies both the UI helper and app bundle; it does not
exercise user permission grants, real window switching or real screen capture.

The `package` target uses macOS `ditto` to preserve the app bundle's metadata in
`build/out/tiny-switcher-VERSION-BUILD-ARCH.zip`. The ZIP is uploaded after
successful checks and key cleanup. Publishing does not unpack, modify, rebuild,
or re-sign the application ZIP. Actions artifacts expire after 14 days and are
not private storage: users with access to the repository can download them,
including signed-in users of a public repository.

### Homebrew releases

This repository doubles as a Homebrew tap; no separate repository or token is
required. Publishing fills in the version, build and ZIP checksum in
`Casks/tiny-switcher.rb.in` and commits `Casks/tiny-switcher.rb` on `master`.
The generated cask pins the release ZIP's SHA-256, supports Apple Silicon on
macOS 14+, and unregisters launch at login during uninstall without resetting
privacy permissions or removing lock files.

To publish, increment the version or build number in `version.cmake`, commit and
push it to `master`, and wait for its **Signed macOS artifacts** run to succeed.
Tag that exact commit with the matching `vVERSION-BUILD`. For example, with
version `0.1.0` and build `2`, replace `FULL_COMMIT_SHA_FROM_CI` below with the
full commit SHA from the successful run:

```bash
git tag v0.1.0-2 FULL_COMMIT_SHA_FROM_CI &&
git push origin v0.1.0-2
```

Use the CI run's commit, not a later documentation or automated cask-update
commit that has no successful application build.

The tag push starts **Publish release**, which automatically finds the latest
successful default-branch build for that commit and downloads its signed ZIP.
It publishes that exact ZIP to
GitHub Releases and updates the Homebrew cask with the ZIP's checksum. No macOS
runner or signing key is needed for publishing. The ZIP's version/build filename
must match the tag. Ordinary pushes to `master` and manual branch runs only
create signed Actions artifacts.

If no successful matching build exists, publishing fails with instructions to
wait for CI and rerun the tag workflow. Missing or expired artifacts fail
explicitly; publishing never starts a replacement build or selects another
commit's artifact.

The publishing job uses `GITHUB_TOKEN` with `contents: write` to create the
`vVERSION-BUILD` release and commit the generated cask, plus `actions: read` to
download the existing artifact. The build job remains read-only. Both jobs use
the `signing` environment, but only the build accesses signing credentials.
Repository rules must permit the publishing job to update
`Casks/tiny-switcher.rb` on `master`; protected branches may require a separately
approved update instead.

Use a new version/build and tag for each release. The job verifies that the tag
still identifies the built commit, and refuses to replace an existing release.
Publishing jobs are serialized, and cask updates target the default branch,
not the release tag. Before creating a release, the job requires a strictly
newer numeric `(major, minor, patch, build)` than every published stable release
(including Latest) and the current cask. It reads the cask at the same blob SHA
used for the conditional update, so a concurrent edit cannot be overwritten.
The workflow publishes the ZIP before updating the cask
so the tap never intentionally references an unpublished asset. Publishing saves
the generated cask in a separate `homebrew-cask-...` artifact before creating the
release. If the cask update fails after publication, download `tiny-switcher.rb`
from that artifact and commit it to `Casks/` only after reviewing it and
confirming no newer version has been published or tapped; do not rebuild
or replace the published ZIP. If publication fails with a draft release
remaining, inspect and remove that draft before rerunning the workflow.
Preserve the release tag and its original commit.

The workflow does not notarize releases, approve macOS permissions, or remove
quarantine attributes. Release assets remain available independently of Actions
artifact retention.

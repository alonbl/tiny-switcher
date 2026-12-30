# tiny-switcher development

For functionality, binary installation and removal, see [README.md](README.md).
Contributor rules live in [AGENTS.md](AGENTS.md).

- [Runtime architecture](docs/architecture.md)
- [Native macOS and browser interfaces](docs/native-apis.md)
- [Development signing and installation](docs/signing.md)
- [Release maintenance](docs/release.md)

## Local development

### Prerequisites

Target the current macOS release; building requires a Mac that supports Xcode 26+.
The toolchain needs Git, the macOS 26+ SDK, Swift 6, `swift-format`, stable Rust
(edition 2024) with rustfmt and Clippy, and CMake 3.25+.

With [Homebrew](https://brew.sh/) installed and your Apple Account signed into
the Mac App Store, install the prerequisites:

```bash
brew install cmake rustup mas
mas get 497799835 # Xcode
export PATH="$(brew --prefix rustup)/bin:$PATH"
rustup default stable
rustup component add rustfmt clippy
```

Open Xcode to complete setup and accept its license. Keep the Rust PATH entry
in your shell configuration. Select Xcode for the current shell without changing
the system-wide selection:

```bash
export DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer"
```

Intel and Apple Silicon source builds use the host architecture.
`TINY_SWITCHER_MACOS_MINIMUM` in `cmake/tiny-switcher-build-config.cmake`
sets the Rust and Swift deployment targets and both bundles' minimum OS.
This deployment floor is not a support commitment for older macOS releases.

### Build, install and launch

Quit any running tiny-switcher instance. From the repository root, run:

```bash
cmake -S . -B build &&
cmake --build build --target create-signing-p12 &&
cmake --build build --target check &&
cmake --build build --target install &&
cmake --build build --target run
```

`create-signing-p12` creates or reuses the local encrypted signing identity.
No signing identity argument is needed for the default setup.

The default configuration is Debug; use `-DCMAKE_BUILD_TYPE=Release` for Release.
Installation defaults to `~/Applications/tiny-switcher.app`, requires no
administrator privileges, and refuses to replace a running instance. Set
`-DCMAKE_INSTALL_PREFIX="/path/to/Applications"` to choose another destination.
CMake retains the selected build type and installation prefix in its cache.

For updates, quit the app and repeat the build block. Reuse the signing identity
and permission grants; do not uninstall or delete the key just to update.
Unchanged bundles are verified without signing them again.

`run` opens the installed app without rebuilding or reinstalling it.
Do not launch the build-directory copy or its internal executables directly.
Publishing the build bundle checks the runtime locks, but CMake's generated
`clean` target removes build outputs without checking them. Only run the
installed copy, which `clean` does not touch.
Only one instance is allowed per user. Ctrl-C stops the launch command's wait,
not the app; use **Quit tiny-switcher** in the menu to stop it.
Build outputs and launch logs are under `build/`.

These are self-signed development builds, not notarized distributions.
Follow [README.md](README.md) for user-granted macOS permissions.

### Uninstall a source build

Quit tiny-switcher, then run:

```bash
cmake --build build --target uninstall
```

This disables launch at login, resets privacy permissions with
`tccutil reset All local.tiny-switcher`, and removes the installed bundle.
Cleanup errors stop removal. Signing credentials, build files, custom Keychain
identities and persistent lock files are preserved.

## Development checks

`cmake --build build --target tools-check` runs the build, signing and
installation utility tests without publishing or installing the app.

`cmake --build build --target switching-check` runs the Rust app, model,
native tracking, input and hotkey tests with separate fixtures, without publishing the app
bundle. It can run while the installed app is open.

`cmake --build build --target check` runs Rust formatting, workspace-wide
compile checks and Clippy with warnings denied, runtime and build-utility tests,
bidirectional Rust/Swift protocol and fragmented UTF-8 pipe/EOF tests, bounded UI transport and
readiness/shutdown fault tests, and the separate Swift
protocol/grid/capture-scheduling test executable. It also compiles and signs
the production app and the separate capture-test bundle, then builds and
verifies the distribution ZIP through `package-check`.

Run `cmake --build build --target check-all` for the full automated build
checks: `check` and
`incremental-check` (rebuild tracked sources in a disposable clone).
Each target can also run independently. This does not run `capture-check`,
install the app or request permissions.

Cargo takes a build-directory lock per invocation. `runtime-binaries` builds
the core and guard together; `process-fixtures` builds the guard and UI fixtures
together. Their individual CMake targets still exist and build the corresponding
pair. The build utility and compatibility fixture remain independent.
To measure contention, start with a fresh `build/bench` directory. Compare
`real` time and Cargo build-directory waits for clean and unchanged Debug checks:

```bash
cmake -S . -B build/bench -DSIGNING_IDENTITY=-
for phase in clean unchanged; do
  /usr/bin/time -p cmake --build build/bench --parallel 8 --target check \
    > "build/bench/$phase.log" 2>&1 || break
  grep -E 'lock on build directory|^real ' "build/bench/$phase.log"
done
```

```bash
cmake --build build --target style
cmake --build build --target style-check
cmake --build build --target capture-check
```

`style` applies Rust and Swift formatting to runtime, tools and tests.
`style-check` checks the same sources without writing changes.
`capture-check` launches `build/tests/tiny-switcher-capture-tests.app` and checks
pixels from **three project-owned windows**, including unselected
tiles and active/inactive full-screen Spaces. It temporarily changes Spaces,
closes its fixtures afterward, and fails explicitly without capture permission.
It does not capture other applications. This fixture has its own stable bundle
ID, `local.tiny-switcher.capture-tests`, and requires its own user-approved Screen
Recording permission; it does not inherit or reset the production app's grants.

For switching changes, also check actual apps across Spaces, full-screen and
minimized windows, mouse-driven focus, rapid release, reverse cycling,
cancellation and closing a selected target. Automated fixtures do not replace
live acceptance.

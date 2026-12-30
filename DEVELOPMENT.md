# tiny-switcher development

See [README](README.md) for features and binary installation/removal,
[AGENTS.md](AGENTS.md) for contributor rules, and the guides to
[architecture](docs/architecture.md), [native APIs](docs/native-apis.md),
[signing and installation](docs/signing.md) and [releases](docs/release.md).

## Prerequisites

Use current macOS, Git, Xcode 26+ (macOS 26+ SDK, Swift 6 and `swift-format`),
CMake 3.25+ and stable Rust (edition 2024) with rustfmt and Clippy.
With [Homebrew](https://brew.sh/) and the Mac App Store signed in:

```bash
brew install cmake rustup mas
mas get 497799835 # Xcode
export PATH="$(brew --prefix rustup)/bin:$PATH"
rustup default stable
rustup component add rustfmt clippy
```

Open Xcode to finish setup and accept the license. Save the Rust PATH in
your shell configuration. To select Xcode for this shell only:

```bash
export DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer"
```

Source builds use the host architecture (Intel or Apple Silicon).
`TINY_SWITCHER_MACOS_MINIMUM` in `cmake/tiny-switcher-build-config.cmake`
sets the compiler and bundle deployment floor, not the support policy.

## Build, install and launch

Quit tiny-switcher, then run from the repository root for both first installs
and updates:

```bash
cmake -S . -B build &&
cmake --build build --target create-signing-p12 &&
cmake --build build --target check &&
cmake --build build --target install &&
cmake --build build --target run
```

The default setup creates or reuses a local signing identity. Keep it and
update without uninstalling to preserve permissions. Development builds are
self-signed, not notarized; follow [first-launch instructions](README.md#first-launch-and-permissions).

CMake caches the build type (Debug) and install prefix (`~/Applications`).
Override them at configure time with `-DCMAKE_BUILD_TYPE=Release` or
`-DCMAKE_INSTALL_PREFIX="/path/to/Applications"`. The default install needs
no administrator privileges. Installation refuses to replace a running app.

`run` opens the installed bundle without rebuilding. Never launch from
`build/`: `clean` removes outputs without checking runtime locks. Launch
logs are under `build/`. Only one instance runs per user. Ctrl-C stops the
wait, not the app; use **Quit tiny-switcher** in the menu.

## Uninstall a source build

Quit tiny-switcher, then run:

```bash
cmake --build build --target uninstall
```

This disables launch at login and resets only tiny-switcher's permissions
before removing the installed bundle. Cleanup failures stop removal.
Signing credentials, Keychain identities, build files and lock files remain.

## Development checks

Run `cmake --build build --target <target>` after configuration:

- `style` formats Rust and Swift sources, including tools and tests.
  `style-check` verifies formatting without edits.
- `switching-check` tests Rust switching, tracking, input, hotkeys and
  selected UI protocol cases with separate fixtures. `tools-check` tests
  build, signing and installation utilities. Neither publishes the app
  bundle; both can run with the installed app open.
- `check` runs formatting checks, Rust workspace checks, Clippy with warnings
  denied, Rust and Swift tests including IPC and lifecycle faults, signed
  app and capture fixture builds, and ZIP verification (`package-check`).
- `check-all` adds `incremental-check`, which tests rebuilds in a disposable
  clone. Neither `check` nor `check-all` installs, requests permissions or
  runs `capture-check`.

For Cargo contention, compare elapsed time and `lock on build directory`
messages on clean and unchanged parallel `check` runs in a separate build
tree. `runtime-binaries` and `process-fixtures` each batch a pair of binaries
to reduce lock waits.

### Live checks

`capture-check` temporarily changes Spaces to verify pixels from three
project-owned windows, including unselected tiles and active/inactive
full-screen Spaces. It closes its fixtures afterward. The signed fixture
(`local.tiny-switcher.capture-tests`) requires separate Screen Recording
approval and fails without it. It neither captures other apps nor inherits
or resets tiny-switcher's grants.

For switching changes, also test real apps across Spaces, full-screen and
minimized windows, mouse focus and tile clicks, rapid release, reverse
cycling, cancellation and closing the selected target.

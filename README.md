# tiny-switcher

A window-first macOS switcher that follows your recent work across applications
and Spaces.

The menu header shows the product version, build number and Git commit hash,
for example **tiny-switcher 0.1.0 (build 1, b47a78f12345)**. A `-dirty` suffix
indicates tracked changes that were not committed when the app was built.
Click the version row (with the copy icon) in the menu to copy these details
for a bug report; the confirmation disappears after two seconds.
**Project on GitHub...** opens the
[repository](https://github.com/alonbl/tiny-switcher) in your default browser.

## Why tiny-switcher exists

This project grew out of frustrations with the macOS switching experience:

1. **People work with windows, not just applications.** Native Cmd-Tab switches
   applications, forcing users to adapt to the system's application model
   rather than move directly between the windows that make up their task.
2. **Within-app switching should follow recency.** Native Cmd-\` does not provide
   the LRU ordering wanted when repeatedly moving between a few windows for
   the current task. A fixed cycle interrupts that workflow.
3. **Task organization should be window-oriented.** The native workspace and
   grouping experience did not provide the task-based organization wanted:
   for example, treating particular Safari windows as part of one task rather
   than treating every Safari window as one application group.
4. **Alternatives did not meet the project's needs.** Other switchers tried
   either did not work as needed, required payment without resolving those
   problems, or depended on undocumented APIs.

tiny-switcher focuses on window-first, recency-based switching, not task-group
management. It also currently depends on some undocumented macOS APIs; those
dependencies and their compatibility risks are documented below.

## Switching and previews

- **Cmd-Tab:** individual windows of regular running applications from every
  Space, including hidden, minimized and full-screen windows. Multiple Safari
  windows appear separately; browser tabs are not separate windows. Apps with
  no accessible windows retain one application entry.
- **Cmd-\`** (the physical grave key): windows of the frontmost application.
- **Shift:** reverse direction. **Escape:** cancel. Release **Command** to switch.
- Both shortcuts follow observed window recency, including mouse-driven focus.
  The first forward step selects the previous target. Existing order stays
  fixed while cycling; newly discovered windows replace their app-only
  placeholder or append without changing the selection.
- Selecting a minimized window restores it; highlighting it does not.
  Selecting an app-only entry requests reopening, like clicking its Dock icon.
  The app decides whether to create a window. Finder remains included even
  when only its desktop is available.
- **Cmd-W:** passes through to the app. If its last tracked window is confirmed
  closed within two seconds, focus moves to the most recently used remaining
  window of another app. It does not reopen windowless apps. Other key presses,
  mouse clicks, or switching apps cancel the pending handoff; save dialogs and
  cancelled closes do not cause a switch.
- Click a preview to switch immediately. Its close icon closes only that window;
  on an app-only tile it requests a normal app quit. Closing keeps the switcher
  open after releasing Command: click or press Return to switch, Escape to
  dismiss. Tiles update only when macOS confirms the change.
  Save prompts and refused closes do not remove tiles or force-quit apps.

The scrollable grid has per-tile titles and icons overlaid at the bottom-right.
Previews load as tiles become visible. Confirmed windowless apps show
**[Closed]**; unresolved app-only entries show **[Application]**. Minimized and
macOS full-screen badges appear at the bottom-left, not for ordinary maximized
windows or unknown state. Capture/permission errors appear inside the preview,
with details on hover. Refreshes keep existing content stable until a result
arrives; failed refreshes label retained images as previous captures.

Safari tiles load local page favicons lazily, retaining the app icon until one
is available. An exact page match is preferred, then a same-site cached icon
(same scheme, hostname and port). No icons are downloaded. Hover over the icon
for its source or the reason it is unavailable.

## Build and run

### Install with Homebrew

After the first Homebrew release is published, install on Apple Silicon with
macOS 14 or newer:

```bash
brew tap alonbl/tiny-switcher https://github.com/alonbl/tiny-switcher
brew install --cask alonbl/tiny-switcher/tiny-switcher
```

Quit and remove any manually installed copy first, including one in
`~/Applications`, to avoid duplicate app registrations. Homebrew installs the app
in `/Applications` by default. Launch it and grant the
[required permissions](#permissions). These builds are self-signed, not
Apple-notarized; Homebrew does not bypass Gatekeeper.

Quit tiny-switcher before upgrading with
`brew upgrade --cask alonbl/tiny-switcher/tiny-switcher` or removing it with
`brew uninstall --cask alonbl/tiny-switcher/tiny-switcher`.
Homebrew uninstall disables launch at login but preserves privacy grants and
persistent lock files. Intel Macs must build from source.

### Download a CI build

Once CI signing is configured, open **Actions > Signed macOS artifacts**, choose
a successful run and download the `arm64` artifact for Apple Silicon.
Extract the included application ZIP, quit any
running tiny-switcher instance and copy `tiny-switcher.app` to `~/Applications`.
Then open it and grant the [required permissions](#permissions).

These builds are self-signed, not Apple-notarized. If macOS blocks first launch,
review the app under **System Settings > Privacy & Security > Open Anyway**.
Managed Macs may prohibit this. Users do not need the signing key or its password.
Artifacts expire after 14 days and require GitHub sign-in to download; artifacts
in a public repository are not private downloads.

Maintainers: see [CI signing and artifacts](IMPLEMENTATION.md#ci-signing-and-artifacts)
for the one-time signing setup.

### Prerequisites

The app runs on macOS 14+; building requires a Mac that supports Xcode 26+.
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

Open Xcode once to complete setup and accept its license before building.
Keep the Rust PATH entry in your shell configuration for future sessions.
Select Xcode for the current shell without changing the system-wide selection
(adjust the path if installed elsewhere):

```bash
export DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer"
```

Intel and Apple Silicon builds use the host architecture.

### Build, install and launch

Build from a Git checkout. After completing the prerequisites, run this block
from the repository root in the same terminal. If tiny-switcher is already
running, quit it from its menu first. The commands stop if any step fails.

```bash
cmake -S . -B build &&
cmake --build build --target create-signing-p12 &&
cmake --build build --target check &&
cmake --build build --target install &&
cmake --build build --target run
```

**Note:** no signing identity argument is needed for the default setup.
`create-signing-p12` creates or reuses an encrypted local signing identity.
`-DSIGNING_IDENTITY=...` is only an optional override; existing build directories
retain their cached choice (see [Optional overrides](#optional-overrides)).

The default configuration is Debug; use `-DCMAKE_BUILD_TYPE=Release` for Release.
The installed app is **`~/Applications/tiny-switcher.app`**. Installation
requires no administrator privileges and refuses to replace a running instance.
Quit the app and repeat the build block to update it. This is a signed
development build, not a notarized distribution.

Normal updates reuse the signing identity and existing permission grants:
do not uninstall, delete the key, or clean the checkout just to update.
Unchanged bundles are verified without signing them again.

`run` opens the installed app, without rebuilding or reinstalling it. You can
also open it from your Applications folder or add it to the Dock; the checkout
is not needed afterward. Do not run the build-directory copy or its internal
executables directly. The menu provides permission settings and **Quit
tiny-switcher**. Ctrl-C stops the launch command's wait, not the app.

To choose another installation folder, configure with
`-DCMAKE_INSTALL_PREFIX="/path/to/Applications"`. Existing build directories
retain their cached installation prefix.

Only one instance is allowed per user. Build outputs and the `run` target's
diagnostic logs are under `build/`.

### Launch at login

Automatic startup is **off by default**. In the installed app's menu, enable
**Launch at Login** to start tiny-switcher when you log in. Disable the same
option to stop automatic startup.

A checkmark means enabled; a mixed mark means macOS approval is still needed.
**Login Items settings...** appears only while approval is pending, providing
a shortcut to System Settings. Clicking the mixed option cancels its pending
registration. Installing or updating the app does not enable automatic startup
or reset an existing preference.

### Signing identity

New builds use the encrypted **tiny-switcher Development** identity created by
`create-signing-p12`. It stores `identity.p12` and a randomly generated `password`
file in `build/signing/` (or `signing/` inside your configured build directory).
The directory is owner-only (`0700`), and both files are owner-only (`0600`).
Keep both private: anyone who can read both can use the signing key.

Neither setup nor builds modify certificate trust or require `sudo`. Each
operation automatically unlocks a temporary Keychain and authorizes Apple's
signing tools; builds sign both binaries and delete that Keychain afterward.
No private-key access or password prompt is needed. The P12 password is never
placed in CMake's cache, build commands or logs. Signature verification checks
integrity, not Apple notarization or Gatekeeper approval.

`make clean` / `cmake --build build --target clean` preserves both signing files.
Deleting the entire build directory or using `git clean -dxff` does **not**;
back up the pair securely before doing that. Neither file belongs in Git.
Setup reuses existing files and refuses incomplete or insecure credentials
instead of silently replacing the identity. Normal builds do not generate keys
or change certificate trust.

#### Optional overrides

To override the default with an existing identity, use its name or certificate
hash. This uses conventional Keychain signing and its access settings:

```bash
cmake -S . -B build -DSIGNING_IDENTITY="<identity name or certificate hash>"
```

The selection persists in `CMakeCache.txt`. To clear a previous override and
restore the project default, run this before the build block above:

```bash
cmake -S . -B build -U SIGNING_IDENTITY
```

Use `-DSIGNING_IDENTITY=-`
only to opt into ad-hoc signing, which can invalidate permission grants after
rebuilds. Switching identities can also require renewed permission approval.

### Uninstall

Quit tiny-switcher, then run:

```bash
cmake --build build --target uninstall
```

This unregisters launch at login, runs `tccutil reset All local.tiny-switcher`
to reset all privacy permission categories **for this app only**, and removes
the installed bundle. Other apps' permissions are never reset. If macOS rejects
login-item or permission cleanup, uninstall stops without deleting the app and
reports the error.

The local P12/password, build files, custom Keychain identities and persistent
lock files are preserved.

## Permissions

Grant user-approved permissions in **System Settings > Privacy & Security**:

- **Accessibility:** enumerate windows and change focus.
- **Input Monitoring:** only if the actual hotkey event tap cannot start after
  granting Accessibility and macOS also reports listening access is blocked.
  Accessibility authorization can already provide this access; a separate
  Input Monitoring entry or prompt is not always needed.
- **Screen Recording** (or **Screen & System Audio Recording**): window previews.
- **Full Disk Access** (optional): Safari's local favicon cache. Use
  **Safari favicons: Full Disk Access...** in the menu, add/enable tiny-switcher,
  then restart it. Switching and previews do not depend on this permission.
  If the app is not listed in settings, add it with the `+` button.

Use **Enable window previews...** in the app menu first: it requests access
through ScreenCaptureKit before opening Screen Recording settings, so macOS can
list tiny-switcher there. This setup request does not take a screenshot.
Restart after changing Screen Recording permission. Approval is always manual;
permissions are never bypassed and are reset only by explicit uninstall.
Without keyboard access, the menu remains available but hotkeys are disabled.
Without Screen Recording, switching works but previews show a permission
message. Input Monitoring stays hidden during Accessibility setup and after
the hotkey event tap starts. A failed passive-listening preflight alone does not
mean this app's active event tap is blocked; an empty macOS permission list
alone does not establish denial.
App Management permission is not required for reopening apps.

## Compatibility and limitations

- Some features depend on **undocumented macOS interfaces** and may break after
  OS updates. See [IMPLEMENTATION.md](IMPLEMENTATION.md) for the dependencies.
- Focus history from before launch is unavailable; recency builds as you work.
- Apps with limited Accessibility support may have incomplete window lists.
  Startup discovery is progressive and can take several seconds for long-running
  apps with windows across Spaces.
  Windows on other Spaces can take time to appear; unresolved entries are not
  treated as closed.
- Protected, closed, minimized or otherwise unavailable windows may not be
  capturable. Full-screen capture routing requires readable full-screen state.
- Cmd-\` uses a physical key code, not layout-aware shortcut configuration.
- Safari favicons require an accessible page URL and an existing local cache
  entry. Private browsing, alternate profiles, start pages and Safari
  Technology Preview may retain the app icon. Same-site icons may omit
  page-specific details such as unread counts.

## Development

See [IMPLEMENTATION.md](IMPLEMENTATION.md) for architecture, versioning and
development checks, and [AGENTS.md](AGENTS.md) for contributor rules.

## License

tiny-switcher is licensed under the [BSD 3-Clause License](LICENSE).

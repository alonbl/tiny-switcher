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
cmake --build build --target create-signing-identity &&
cmake --build build --target check &&
cmake --build build --target install &&
cmake --build build --target run
```

**Note:** no signing identity argument is needed for the default setup.
`create-signing-identity` creates or reuses **tiny-switcher Development**.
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

New builds default to **tiny-switcher Development**, a local self-signed
code-signing identity created by `create-signing-identity`. The target imports
it into your default user Keychain and adds user-level trust for code signing
only. Approve any macOS Keychain prompts. It does not alter system trust,
grant application permissions, or create an Apple-issued distribution identity.
The first build may ask to let `codesign` access the new private key. Enter
your Keychain password (normally your Mac login password) in that macOS
dialog; no separate certificate password is created. Cancelling prevents
signing and may produce `errSecInternalComponent`.
Signing changed code can prompt again, depending on your Keychain access
approval. Installation itself does not require a password or **Always Allow**.

The target reuses an existing valid identity instead of replacing its key.
If an existing certificate is invalid or missing its private key, it stops
with instructions to resolve the problem in Keychain Access. Normal builds
never create certificates or change Keychain trust. Temporary key material is
kept outside the checkout and removed after setup.

#### Optional overrides

To override the default with an existing identity, use its name or certificate
hash:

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
reports the error. Older installed builds may need updating first to support
login-item cleanup.

Signing identities, build files and the persistent lock files are preserved.
To separately delete **tiny-switcher Development**, including its private key
and user trust settings, run this after uninstalling:

```bash
cmake --build build --target delete-signing-identity
```

This affects every build using that identity, but never deletes a custom
signing identity. Ambiguous matches or orphan certificates require manual
review in Keychain Access. Recreating the identity later can require renewed
permission approval.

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

# tiny-switcher implementation

For usage and setup, see [README.md](README.md). Contributor rules live in
[AGENTS.md](AGENTS.md).

## Process ownership

- **Rust** owns the event tap, native window tracking, selection, recency and
  lifecycle policy. The core requests Accessibility and keyboard-event access.
- **Swift/AppKit** owns the menu bar, overlay and ScreenCaptureKit integration.
  Screen Recording access is needed by this helper inside the signed bundle.
- Newline-delimited JSON carries overlay snapshots and favicon updates to
  Swift; readiness and user actions return on stdout, diagnostics on stderr.
  UI EOF terminates the helper; quitting the UI stops the core.
- Rust pumps AppKit events and explicitly registers a Quit AppleEvent handler.
  External AppleEvent delivery is initialized before the UI starts. Quit requests
  are acknowledged before orderly Rust shutdown, including during permission setup.
- A held lock under `~/Library/Application Support/tiny-switcher/` enforces one
  core per user. File presence alone does not mean the app is running.
- Rust prioritizes Accessibility setup, then attempts the actual active hotkey
  event tap. Passive-listening preflight does not gate that attempt. Input
  Monitoring appears only if tap creation fails and listening access is denied;
  failed tap attempts are joined and retried at most every two seconds while
  permissions remain unchanged.

## Input, focus and discovery

An event-tap thread queues input without blocking on Accessibility (AX) calls
or IPC. Rust observes `NSWorkspace` and AX notifications; window recency comes
from `AXFocusedWindowChanged`. Requested focus is verified, and transient focus
changes during switching do not replace the intended history. Unseen targets
use deterministic title/PID/ID ordering until focus is observed.

WindowServer IDs, owning PIDs and retained AX elements identify windows.
Partial `AXWindows` lists do not delete cached windows; AX liveness distinguishes
closed handles from retained live windows, even when WindowServer temporarily
omits their surfaces during a lock or Space transition. A bounded background worker
resolves missing cross-Space handles and returns IDs to the core's main thread.
Unfinished scan batches resume after a 50 ms pause, independently of the
two-second application reconciliation. Scans remain serial and bounded;
unresponsive apps back off for two seconds rather than delaying healthy apps.
Exhausted scans remain unresolved, not closed; previously observed windows
survive Space changes.

Workspace session/display/system notifications arm recovery. Lock-screen
activation through `com.apple.loginwindow` also suspends window reconciliation,
including locks without a session-switch notification. The next regular-app
activation or switcher shortcut refreshes every tracked app before reconciliation,
restarts discovery and invalidates the UI's ScreenCaptureKit inventory. A shortcut
can arrive after unlock while macOS still reports loginwindow as frontmost.
Recovery retires old scan cursors/backoff and capture results, not window recency
or valid displayed images. Closure exclusions are cleared, and AX handles
invalidated during recovery are retired without declaring their WindowServer
surfaces closed; cross-Space discovery can resolve fresh handles for them.
Suspending the workspace cancels an open switch or pending close handoff.

## Favicons

A bounded AX search reads Safari's `AXWebArea` URL without traversing page
contents or raising windows. A Rust worker queries
`~/Library/Safari/Favicon Cache/favicons.db` read-only. Missing URLs retry while
the switcher is open; discovery never waits for icons. URLs stay in memory and
are not logged or sent to the UI. Swift decodes images off-main with size/cache
limits and preserves their aspect ratio.

## Previews

The explicit **Enable window previews...** action awaits a ScreenCaptureKit
shareable-content request before opening Screen Recording settings. It discards
the result without capturing pixels, surfaces request errors, and prevents
overlapping requests. Regular preview scheduling still requires preflight access.

ScreenCaptureKit captures visible tiles serially, prioritizing uncaptured tiles
and the selection, at up to 512 by 320 pixels. Images are released when tiles
scroll out of view or the overlay closes; retired results are rejected.
If the cached shareable-content snapshot omits a requested window, the next
capture attempt reloads it instead of repeatedly using an incomplete inventory.

On macOS 26+, ordinary windows use `captureScreenshot`; full-screen windows use
`captureSampleBuffer` to avoid error `-3811` on inactive Spaces. Older systems
use `captureImage` for ordinary windows. Routing uses reported full-screen state,
not an automatic fallback after a capture error.

## Undocumented dependencies

- `_AXUIElementGetWindow`: maps AX elements to WindowServer IDs.
- `_AXUIElementCreateWithRemoteToken`: resolves cross-Space AX elements.
- `AXFullScreen`: supplies full-screen state for badges and capture routing.
  Read failures are logged and do not prevent window listing.
- Safari's favicon database schema and icon-file layout.

These are compatibility risks, not supported Apple contracts. They may change
with OS or application updates.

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
confirm that registration is absent before the core runs the app-scoped
`tccutil reset All local.tiny-switcher` and removes the bundle. Cleanup failures
preserve the installation; persistent lock inodes are never unlinked.

## Development signing

The explicit `create-signing-identity` CMake target runs the Rust core in a
setup-only mode, without starting hotkeys or the UI. `src/signing.rs` uses the
system OpenSSL and `security` tools with explicit argument arrays to create a
self-signed RSA certificate restricted to code signing. Temporary material
lives in a private directory outside the checkout; the imported private key
is non-extractable and its access list permits `/usr/bin/codesign`.

Setup uses a separate held lock, reuses a valid named identity, and refuses
to replace a conflicting certificate. Trust is scoped to the current user
and code-signing policy. CMake defaults to the identity's name but preserves
an explicit or cached `SIGNING_IDENTITY` override, including ad-hoc `-`.
The target depends only on the unsigned Rust build, so it can bootstrap signing
without building or launching the app bundle.

Packaging tracks the Rust/Swift binaries, bundle metadata, signing identity and
build configuration as inputs. Unchanged bundles are not re-signed; the `app`
target still verifies their signatures on every build. Swift configuration
changes also invalidate its compiled output, and Rust checks use the selected
Debug/Release profile.

`delete-signing-identity` is a separate explicit operation. It selects the exact
development identity name in the default user Keychain, including expired or
untrusted identities, rejects distinct matching certificates, and deletes the
selected fingerprint with `security delete-identity -t` to remove the private
key and user trust as well. It does not use the `SIGNING_IDENTITY` override to
select a certificate and does not change the CMake cache.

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
`Cargo.toml` or `Cargo.lock`.

The `build-info` target combines the same version/build values with the current
Git commit and tracked worktree state on every build, including after commits
made without reconfiguring CMake. It generates the Swift build information and
`Info.plist`, rewriting them only when their contents change so unchanged
builds do not recompile or re-sign.

## Development checks

`cmake --build build --target check` runs Rust formatting, compile checks,
Clippy with warnings denied, selection/input tests, a fragmented-UTF-8
Rust-to-Swift pipe/EOF test, Swift protocol/grid/capture-scheduling checks,
Swift strict compilation and app packaging.

```bash
cmake --build build --target style
cmake --build build --target capture-check
```

`style` applies Rust and Swift formatting. `capture-check` launches the signed
app and checks pixels from **three project-owned windows**, including unselected
tiles and active/inactive full-screen Spaces. It temporarily changes Spaces,
closes its fixtures afterward, and fails explicitly without capture permission.
It does not capture other applications.

For switching changes, also check actual apps across Spaces, full-screen and
minimized windows, mouse-driven focus, rapid release, reverse cycling,
cancellation and closing a selected target. Automated fixtures do not replace
live acceptance.

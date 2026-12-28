# tiny-switcher development

For functionality, binary installation and removal, see [README.md](README.md).
Contributor rules live in [AGENTS.md](AGENTS.md).

## Local development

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

Open Xcode to complete setup and accept its license. Keep the Rust PATH entry
in your shell configuration. Select Xcode for the current shell without changing
the system-wide selection:

```bash
export DEVELOPER_DIR="/Applications/Xcode.app/Contents/Developer"
```

Intel and Apple Silicon source builds use the host architecture.
`TINY_SWITCHER_MACOS_MINIMUM` in `cmake/tiny-switcher-build-config.cmake`
sets the Rust and Swift deployment targets and both bundles' minimum OS.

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

## Process ownership

### Source and artifact boundaries

The root `Cargo.toml` is workspace-only, coordinating the runtime
`tiny-switcher` package under `switcher/`, the build-only `tiny-switcher-tools`
package under `tools/`, the shared `tiny-switcher-common` library under
`common/`, and process test fixtures under `tests/`. Each package owns its
manifest. The tools package owns bundle staging, signing,
certificate setup and source installation/uninstallation; CMake invokes it from
the Cargo build directory, and it is never copied into the application bundle.
Runtime and tools use the common library for the same locks and signal
handling. Neither depends on the other; common depends only on `anyhow` and
`libc` and is built by Cargo as a library dependency.

Runtime Rust sources live in `switcher/src/`, including thin executable entry
points and library implementation modules. `switcher/Cargo.toml` declares
the binary entry points; `switcher/src/lib.rs` is the conventional library root.
Build utilities follow the same flat source layout under `tools/src/`.
Under `switcher/src/native/`, `tracker.rs` owns the inventory and work queues.
Its `tracker/` modules handle window caching, enumeration, reconciliation,
remote adoption and browser document tracking on the same thread.
`inventory.rs` reads WindowServer surfaces, `applications.rs` handles AppKit
application requests, and `activation.rs` isolates private window activation.
Accessibility handles, observers, and permissions have separate modules.
Every adopted AX element receives its messaging timeout before its first query;
timeouts are object-local, not inherited from the application's element.
`switcher/CMakeLists.txt` coordinates the runtime components and shared build
metadata. Each component owns its targets: `switcher/src/CMakeLists.txt` builds
Rust, `switcher/ui/CMakeLists.txt` builds and formats Swift, and
`switcher/app/CMakeLists.txt` owns bundling, signing, packaging, installation and
launch targets. Bundle metadata templates live in `switcher/app/`; reusable
CMake helpers remain in the top-level `cmake/` directory.

`app.rs` coordinates the event loop and workspace recovery. Its `switching`,
`focus` and `close_handoff` modules own gesture ordering, activation verification
and Cmd-W policy respectively. `model.rs` keeps recency and selection independent
of native operations. `browser_icons.rs` schedules URL reads and cache batches.

`tools/AppIcon.swift` draws the application icon at standard and Retina sizes.
The `app-icon` target uses Apple's `iconutil` to assemble the generated images
into `tiny-switcher.icns`. Bundling copies it into `Contents/Resources` before
signing; `CFBundleIconFile` makes it available to Finder and application launchers.
The icon generator is build-only and is not shipped in the app.

Rust unit-test bodies live in `tests/src/` and `tools/tests/unit/`, loaded only
through `cfg(test)` modules. Swift runtime sources live in `switcher/ui/`;
`SwitcherUI` routes decoded commands to `MenuBarController` and `OverlayController`.
The overlay owns its `PreviewScheduler` and shared favicon image cache. Protocol models,
favicon decoding, window cards, capture and login-item integration are separate.
Assertions, fakes and test entry points live in `tests/ui/` and compile into separate
executables. The production UI supports IPC and installed-app login cleanup,
not self-test or capture-test modes. The runtime core accepts no arguments;
its hotkey-restoration child has a separate small entry point under
`switcher/src/tiny-switcher-hotkey-guard.rs`, with no UI or switching logic.

The `app` and `package` targets contain the core, UI and hotkey-guard executables.
Both helpers are signed individually before the enclosing app bundle is signed.
`check` separately builds and runs the test targets, and builds a signed capture
fixture bundle under `build/tests/`. Test bundles are never installed or
included in the release ZIP. The guard and UI process fixtures exercise readiness, pipe faults, EOF, and
exit handling without changing native shortcuts and are not bundled.
The Rust application tests also start the Swift test executable with synthetic
tracked windows and a fixture capture provider. Starting without a session,
they check layout and selection replies over the real IPC path for both
shortcuts, mode changes, arrow navigation and early release.

### Runtime processes

- **Rust** owns the event tap, native window tracking, selection, recency and
  lifecycle policy. The core requests Accessibility and keyboard-event access.
- **Swift/AppKit** owns the menu bar, overlay and ScreenCaptureKit integration.
  Screen Recording access is needed by this helper inside the signed bundle.
- Newline-delimited JSON carries overlay snapshots and favicon updates to
  Swift; readiness and user actions return on stdout, diagnostics on stderr.
  Swift decodes commands into an enum with command-specific required payloads
  and a typed switching mode; invalid payloads fail before UI dispatch.
  Both directions require UTF-8 newline-terminated messages of at most 1 MiB
  (excluding the newline); malformed, oversized and truncated frames fail
  explicitly. Swift's input worker waits for each main-thread delivery before
  reading the next message, including EOF, so pending UI callbacks cannot grow
  without bound. Only the worker waits, never the AppKit main thread.
  UI EOF terminates the helper. UI quit or transport failure signals the core
  independently of the event backlog, retiring queued gestures and handoffs.
  Rust uses cancellable nonblocking UI pipes: shutdown first drains queued
  writes and waits up to two seconds for EOF-driven exit, then cancels and
  joins both transport workers even if a pipe is blocked. A remaining owned
  child receives SIGTERM and another two-second wait. A timeout reports its
  PID without force-killing; child exit remains unconfirmed.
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

Carbon `RegisterEventHotKey` registrations back the event tap for Cmd-Tab,
Cmd-Shift-Tab, Cmd-` and Cmd-Shift-`. During Secure Input, macOS dispatches these
registered shortcuts without exposing protected typing to the event tap.
The normal tap consumes switching chords before Carbon dispatch, avoiding
duplicate steps. Carbon callbacks stay on the AppKit main thread; modifier
state polling completes a Carbon-started selection when Command is released,
including when release preceded callback delivery. Held shortcuts use macOS
repeat timing. Arrow, Escape and Return registrations exist only during a selection.
Physical presses and received mouse actions share increasing input sequences.
Autorepeat retains its originating press's sequence. A valid tile selection
retires older queued input and held shortcuts without cancelling newer presses.
Consuming an older terminal action does not cancel a newer Carbon hold.
Rust delays overlay presentation until Command remains held for more than 200 ms.
Hidden `prepare` snapshots obtain the grid layout without showing the panel or
starting preview capture. Selection changes preserve the original deadline;
release, cancellation and errors retire it. The main loop checks current
Command state before sending the visible snapshot, so quick switches do not flash.
Each initial or replacement session sends a full snapshot with a fresh nonzero
generation. Only an active session accepts selection or snapshot updates.
If a required snapshot cannot be queued, the core cancels the gesture rather
than sending selection indices against a different list.
`select` frames contain only the generation and selected index. Consecutive
unsent selections share one queue slot; control frames and full snapshots
are ordering barriers. Swift ignores retired generations and out-of-range indices.
Swift reports its rendered column count with the session generation; Rust owns
grid navigation and bounds any arrow input waiting for the first layout report.
Linear cycling does not wait for layout. Vertical navigation and any following
steps stay ordered; an early commit waits for their layout before dispatching
the final target. Later gestures wait in a bounded queue and replay after that
commit, including when its target has closed. Escape cancels both the waiting
session and queued gestures immediately. Missing initial layout feedback cancels
switching after two seconds, reports the error and releases input interception;
queued input through that cancellation is discarded. Retired layout reports are
ignored. Session state owns deferred commit completion.
Changing switching mode retires the snapshot without ending the input gesture
or restarting its presentation delay.
The tap tracks held Command and unacknowledged presses independently of snapshot
visibility. The core acknowledges cycling only when applied, not while deferred
behind another gesture's layout. Retiring an older snapshot therefore cannot
discard a newer gesture's release or allow typing through before it is prepared.
Redundant releases after the session has ended are ignored by the core.
The event tap consumes unrelated key-downs
while switching and pairs their key-ups even after dismissal. Keys already
forwarded before the overlay opened still deliver their matching release.
Modifier-state events remain visible to keep the application's held modifiers
balanced. Mouse input is unchanged. Secure Input prevents interception of
protected typing; only the registered shortcuts are available in that mode.

A Rust child executable, `tiny-switcher-hotkey-guard`, owns suppression of the
two native application-switching shortcuts. The core launches it from the same
bundle's `Contents/MacOS` directory without arguments.
It snapshots their enabled states, confirms
readiness over JSON stdout, then waits for EOF on its stdin lifetime pipe.
Shutdown or a core crash closes that pipe and restores the original states.
The core waits at most ten seconds for a newline-terminated readiness message
of at most 1 KiB. Startup failures close the lifetime pipe. During shutdown it
unregisters its Carbon shortcuts before closing that pipe and waits up to two
seconds for the child. A timeout reports the child's PID and unconfirmed
restoration; the helper is not force-killed and may finish restoring afterward.
A separate held `hotkeys.lock` prevents overlapping guards.
Secure Input itself is never disabled. Cmd-` needs no symbolic suppression.
Forcibly killing both the core and its guard can prevent restoration; quitting
normally is required before installing or uninstalling.

An event-tap thread queues input without blocking on Accessibility (AX) calls
or IPC. Rust observes `NSWorkspace` and AX notifications; window recency comes
from `AXFocusedWindowChanged`. Requested focus is verified, and transient focus
changes during switching do not replace the intended history. Unseen targets
use deterministic title/PID/ID ordering until focus is observed.
Workspace activation queues a fallback focused-window read. The core advances
one step per event batch, checks the frontmost PID before accepting the result
and discards pending work when newer foreground focus evidence arrives.
When the current window is unknown, a shortcut shares that read or queues one
instead of querying AX during input handling. An unavailable window does not
restart the read when the queued gesture resumes.
An unavailable AX application leaves its regular app selectable with unknown
window state. Observer creation failures do not prevent window enumeration.
Failed initialization and application or window notification subscriptions retry during reconciliation,
at most once every two seconds, without replacing successful subscriptions.
Window retries follow retained AX handles and stop on closure. Workspace recovery
rearms window subscriptions as the reconciliation cursor verifies each handle.
Window notification registrations carry the PID and WindowServer ID in the
opaque 64-bit AX callback context. Title, minimize, restore and destruction
events coalesce by key on the main run loop (up to 1024 distinct pending keys).
The core verifies the retained target and refreshes only that window. Failed
metadata reads retry after two seconds, and recovering a window subscription
queues a fresh read. Known focus targets use the same queue; unknown targets
trigger app enumeration. If the observed foreground window is missing, switching
waits for its arrival or the end of that enumeration under the same startup
deadline. Workspace recovery discards pre-sleep changes.
When focus notifications recover, a fresh focused-window read resynchronizes
the foreground app; missed historical focus order is not reconstructed.
Recovering window-creation notifications also forces enumeration, even for
an app with a previously readable list. Activating a known application does
not by itself trigger a membership scan.
The focus-transition guard also ignores intermediate activations of other apps
(including Finder during Space changes). Rapid switching uses the last accepted
focus, not a transient frontmost app. Mouse clicks and non-switcher key presses
end the guard and queue a fresh focus read for the foreground app.
The two-second deadline reconciles remaining transitions with
fresh frontmost-app and focused-window reads. An earlier activation callback is
not sufficient: if the selected window did not retain focus, the actual focus
is recorded and the failed switch is reported.

Window switching names the target WindowServer ID when fronting its process,
rather than activating the application first and potentially visiting its
previous Space. The process-targeted key-window event uses a paired down/up
outside window content, followed by an Accessibility raise. Minimized windows
are restored before this sequence.

WindowServer IDs, owning PIDs and retained AX elements identify windows.
New switching sessions open from cached candidates without a full liveness
sweep. Reconciliation indexes retained windows by PID and WindowServer ID
so each cursor step checks only its target. Periodic checks yield between
liveness, individual subscriptions, minimized state and full-screen state.
Sweeps, new notifications, overdue retries, remote adoption and application
enumeration take turns sharing a 10 ms budget. Reads resume between AX calls
on the owning thread, rotating between sources even during partial reads.
The first foreground enumeration and any foreground refresh blocking a
shortcut get every other application turn. Completion or cancellation ends
the priority without dropping outstanding work. While waiting for discovery,
the core queues the gesture, including early release, for up to two seconds.
The overlay delay starts at the original key press, not at inventory completion.
Individual operations can exceed that
budget; AX reads have a 200 ms timeout. Input is processed between batches.
The overlay skips rebuilding candidates when the tracker revision is unchanged.
Successful tile close requests accelerate reconciliation until the target
disappears, the session ends or two seconds elapse.
Partial or unavailable `AXWindows` lists cannot establish closure. The HID tap
samples the foreground PID on Cmd-W using the legacy Process Manager calls
`GetFrontProcess` and `GetProcessPID` without accessing AppKit. An unknown PID
or a mismatch with the foreground app at delivery skips the handoff. Cmd-W
prioritizes the source PID and waits for a fresh queued enumeration before
checking WindowServer inventory. Timeout or user interaction cancels the
handoff without abandoning the tracker's work. A ready handoff waits for
queued events to drain and rechecks WindowServer inventory after any new
source enumeration, without extending the original two-second deadline.
After blocking AX checks, the core rechecks the foreground PID, deadline,
shutdown and queued events before restoring or activating the target.
An intervening app activation cancels the handoff even if the source app
has already returned to the foreground when the notification is processed.
Cmd-W monitoring is discarded during an active or deferred switch. The key
already went to its original app, so replaying it could monitor the wrong PID.
Partial lists do not delete cached windows; AX liveness distinguishes
closed handles from retained live windows, even when WindowServer temporarily
omits their surfaces during a lock or Space transition. A bounded background worker
resolves missing cross-Space handles and returns IDs to the core's main thread.
The tracker queues up to 1024 unresolved identities, excludes them from
duplicate scans and validates the window identity on each of up to three
adoption attempts, two seconds apart. Exhaustion schedules one delayed rescan
with its own cursor and budget for that surface.
Unfinished scan batches resume after a 50 ms pause, independently of the
two-second application reconciliation. Scans remain serial and bounded;
unresponsive apps back off for two seconds rather than delaying healthy apps.
After an immediate retry fails, each scan keeps up to 32 failed element IDs
for one final probe at least 250 ms later, one per slice. Only these bounded
retries can continue once the five-second forward scan budget is exhausted.
Exhausted scans remain unresolved, not closed; previously observed windows
survive Space changes.

Workspace session/display/system notifications arm recovery. Lock-screen
activation through `com.apple.loginwindow` also suspends window reconciliation,
including locks without a session-switch notification. The next regular-app
activation or switcher shortcut queues every tracked app for refresh,
restarts discovery and invalidates the UI's ScreenCaptureKit inventory. A shortcut
can arrive after unlock while macOS still reports loginwindow as frontmost.
Recovery retires old scan cursors/backoff and capture results, not window recency
or valid displayed images. Closure exclusions are cleared, and AX handles
invalidated during recovery are retired without declaring their WindowServer
surfaces closed; cross-Space discovery can resolve fresh handles for them.
Suspending the workspace cancels an open switch or pending close handoff.

## Favicons

`browser_icons.rs` schedules work on session, inventory and metadata changes
and explicit retry deadlines. Stable sessions do not rebuild cache requests on
each event-loop pass. Only one cache job is outstanding, including access probes.

A dedicated AX worker resolves one browser window at a time. Only the PID,
WindowServer ID, optional remote element ID, browser and validation metadata
cross threads. The worker creates and releases its own AX elements, resolving
the window by remote token or matching its ID among `AXWindows`, focused and
main windows. A 250 ms deadline is checked between operations; an individual
AX call can exceed the remaining budget. The bounded `AXWebArea` search does
not traverse page contents or raise windows. Session retirement and workspace
changes cancel reads, and results must match the latest window metadata
revision. Minimize and restore events preserve pending reads. Repeated focus
or enumeration requests coalesce while a read is pending, but a title
notification can invalidate it even when the text is unchanged.
Shutdown cancels and joins the worker. A separate Rust worker queries
`~/Library/Safari/Favicon Cache/favicons.db` read-only. Missing URLs retry while
the switcher is open; discovery never waits for icons. URL reads start as soon
as the overlay opens, with one window read per pass and a 50 ms pause between
reads. Missing or changed page URLs get a 250 ms advantage when ordering due
reads. Older revalidations therefore outrank repeated failures without delaying
a cached page when no other read is due.
Discovered window URLs stay in memory and are not logged or sent to the UI. Swift decodes images
off-main with size/cache limits and preserves their aspect ratio.
The tracker keeps opaque page IDs with live windows, independent of overlay
scope. Closing a window or changing its URL or title retires its ID.
Swift retains the last successfully decoded image for that
page across overlay sessions. Images are reused while their bytes are unchanged;
failed refreshes retain the image and label it as previous in the tooltip. The 128-entry
cache evicts least-recently-used pages individually, not the entire cache.

Firefox uses the same bounded URL search and retry scheduling. Mozilla's
[`MOXWebAreaAccessible`](https://github.com/mozilla/gecko-dev/blob/master/accessible/mac/MOXWebAreaAccessible.mm)
exposes `AXWebArea` and `AXURL`. Before each lazy Firefox URL read, Rust queries
the application's `AXRole`. Firefox's
[`GeckoNSApplication`](https://github.com/mozilla/gecko-dev/blob/master/accessible/mac/Platform.mm)
initializes its lazy Accessibility tree on this standard attribute read.
This avoids requiring a writable `AXEnhancedUserInterface` attribute, which
Firefox can reject as unimplemented. The role read does not change macOS
permission grants or Firefox preferences.
Temporary missing URLs or failed reads retain the last known URL and retry;
the icon tooltip labels pending revalidation. A changed window title clears
the old URL, and a successful read replaces it even when the title is unchanged.
Profile paths come from
`~/Library/Application Support/Firefox/profiles.ini`, including absolute paths.
Only `favicons.sqlite` and its WAL are read, not `places.sqlite`, cookies or
page contents. Firefox can hold an exclusive database lock, so the worker copies
the database and WAL, including their saved page-to-icon mappings, into a
private temporary directory. Device/inode, size,
modification and change timestamps must remain unchanged across the copy;
SQLite validates the recovered copy before queries. Changed or failed snapshots
are reported and retried while the overlay remains open.
Unchanged snapshots are reused. Source databases are never opened for writing.

Firefox snapshots are limited to 16 profiles and 64 MiB in total. Copying checks
cancellation between 64 KiB chunks with a 250 ms deadline; SQLite queries use
the same deadline/cancellation handling as Safari. Exact page matches across
profiles precede same-origin fallbacks, including root `/favicon.ico` records
that Firefox does not associate with individual pages. For both browsers, Rust
loads the image bytes and sends them as base64 over IPC, with shared limits of
256 KiB per image and 16 MiB of raw image data per lookup batch. Safari icon
files are opened read-only and checked for regular-file type and bounded size;
reads check cancellation and a 250 ms deadline between 64 KiB chunks.
Swift receives no cache-file paths and never reopens a browser's icon files.
A FIFO of window keys schedules at most 64 lookups per batch, so even maximum
size images fit. Changes replace pending metadata in place; retries join the
tail. When the batch budget expires, unattempted keys keep their place ahead
of retries. The next batch waits for the writer to take the previous batch's last
frame. A separate single-batch queue cannot consume control-message capacity.
The pipe writer prioritizes control messages between frames and serializes
one icon per frame, once, off the core event-processing thread. Each frame stays
below the 1 MiB protocol limit. Hiding the overlay discards pending icons; an
already-started frame must finish before the next command to preserve framing.
The core sends generation-scoped `pages` bindings before publishing icon data.
The writer checks the control queue under the icon publication lock and
releases it before encoding or writing a frame. Swift
rejects images for retired sessions and mismatched or unbound pages, and
bounds its shared decoded-image cache
to 128 entries.
SVG-only records are not passed to the raster decoder. No intermediate icon
files are created; temporary snapshots expire after five idle seconds or
on orderly worker shutdown. No network requests are made. Read failures
retry per window, starting at 500 ms and doubling to eight seconds. Cache
misses back off from two to 30 seconds. An inaccessible Safari database is
rechecked after a minute or on an explicit access request. Unsupported URLs
skip cache lookups. Rust schedules decode retries by session and page; cards
retain a digest and skip decoding identical failed payloads.
Notifications before a deadline do
not advance or postpone it. Retired or hidden sessions cannot schedule retries.

Retiring a session cancels its cache work. Each batch shares a two-second
deadline. Shutdown cancels the active batch before joining its worker. Cancellation
is checked between windows and by SQLite's progress handler during queries.
Each schema check or window lookup has a 250 ms execution budget; lock contention
retains its separate 20 ms busy timeout. These bound SQLite work, not a stalled
operating-system file read. Cancelled batches are not delivered. Cache and
per-window diagnostics report status changes, including changed errors and
recovery, rather than repeating identical messages on every request.

## Previews

With `TINY_SWITCHER_PERF=1`, the UI logs one aggregate per visible session on
hide or replacement. Presentation and first selected preview timings start
at the shortcut, using `CLOCK_UPTIME_RAW` in both processes. Presentation
measures ordering the panel front, not display scanout. Reports include
inventory reloads, capture count, total capture time, failures and peak
retained previews, without titles, URLs or image data.

The explicit **Enable window previews...** action awaits a ScreenCaptureKit
shareable-content request before opening Screen Recording settings. It discards
the result without capturing pixels, surfaces request errors, and prevents
overlapping requests. Regular preview scheduling still requires preflight access.

Scrolling immediately reschedules visible tiles. Each capture rechecks
visibility before starting and before delivering its result.
ScreenCaptureKit captures visible tiles serially, prioritizing uncaptured tiles
and the selection, at up to 512 by 320 pixels. Images are released when tiles
scroll out of view or the overlay closes; retired results are rejected.
The shareable-content inventory is indexed by PID and window ID. Each cached
window is consumed once so the next capture can pick up resized frames. Unused
entries expire after three seconds. Missing windows share a 250 ms negative
cache without evicting other entries. Consumed windows bypass that delay.
Within an overlay session, cards are reconciled by PID/window ID. Metadata
updates and additions retain other cards' previews and favicons; removed cards
release their images. Per-card revisions reject captures started before a
minimized, full-screen or closed state change, removal or visibility change.
Title changes keep in-flight captures and update only affected cards. Display
changes relayout the prepared grid without waiting for another snapshot.

On macOS 26+, ordinary windows use `captureScreenshot`; full-screen windows use
`captureSampleBuffer` to avoid error `-3811` on inactive Spaces. Older systems
use `captureImage` for ordinary windows. Routing uses reported full-screen state,
not an automatic fallback after a capture error.

## Undocumented dependencies

- `CGSIsSymbolicHotKeyEnabled` and `CGSSetSymbolicHotKeyEnabled`: preserve and
  temporarily suppress native app-switching shortcuts (IDs 1 and 2) while
  registered hotkeys own those chords. The restoration child owns these calls;
  missing symbols, suppression errors and registration errors stop startup.
- `_AXUIElementGetWindow`: maps AX elements to WindowServer IDs.
- `_AXUIElementCreateWithRemoteToken`: resolves cross-Space AX elements.
- `_SLPSSetFrontProcessWithOptions`: fronts a specific window and its process
  using a user-generated switch. Resolved from the SkyLight symbols loaded by
  AppKit; a missing symbol or failed request is an explicit switching error.
- `SLPSPostEventRecordTo` and the private `CGSEventRecord` layout: make the
  selected window key without clicking its content. Both event edges are posted,
  including on error, and posting failures are surfaced.
- `AXFullScreen`: supplies full-screen state for badges and capture routing.
  Read failures are logged and do not prevent window listing.
- Safari's favicon database schema and icon-file layout, and Firefox's
  `moz_pages_w_icons`, `moz_icons_to_pages` and `moz_icons` favicon tables.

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
confirm that registration is absent before the utility runs the app-scoped
`tccutil reset All local.tiny-switcher` and removes the bundle. Cleanup failures
preserve the installation; persistent lock inodes are never unlinked.

Build-utility subprocesses use nonblocking stdout/stderr with a 1 MiB limit
per stream and a two-minute deadline. Cancellation or timeout requests SIGTERM
and waits up to two seconds for confirmed exit, without force-killing.
Unconfirmed exit reports the owned PID and preserves temporary files and
Keychains; wait for that process to exit before retrying. Keychain cleanup
still runs after cancellation, with its own 30-second deadline.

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
owner-only `signing/` directory. Both files are `0600`; symlinks, hard-linked files,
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

## Development checks

`cmake --build build --target check` runs Rust formatting, workspace-wide
compile checks and Clippy with warnings denied, runtime and build-utility tests,
a fragmented-UTF-8 Rust-to-Swift pipe/EOF test, bounded UI transport and
readiness/shutdown fault tests, and the separate Swift
protocol/grid/capture-scheduling test executable. It also compiles and signs
the production app and the separate capture-test bundle.

Run `cmake --build build --target check-all` for the full automated build
checks: `check`, `package-check` (extract and verify the ZIP) and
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

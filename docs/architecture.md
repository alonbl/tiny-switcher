# Runtime architecture

[Development guide](../DEVELOPMENT.md)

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
Its `tracker/` modules handle window caching, enumeration, remote adoption and
browser document tracking on the same thread. `scheduler.rs` chooses the next
operation without making AX calls; `reconciliation.rs` executes it and applies
the result. See also [native interfaces](native-apis.md).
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
`ui.rs` owns presentation state. `ui/protocol.rs` defines and validates wire
messages; `ui/transport.rs` manages the child process, queues and pipe workers.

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
  explicitly. If a snapshot exceeds the limit, Rust retries with shortened
  UTF-8 display labels, preserving all window identities and selection.
  Swift's input worker waits for each main-thread delivery before
  reading the next message, including EOF, so pending UI callbacks cannot grow
  without bound. Only the worker waits, never the AppKit main thread.
  A Dispatch I/O stream writes responses in order with at most 256 outstanding.
  Menu quit and input EOF seal the stream and drain accepted responses before
  exit. Overflow, write errors, a second without progress or a drain exceeding
  one second fail the helper.
  UI EOF terminates the helper. UI quit or transport failure signals the core
  independently of the event backlog, retiring queued gestures and handoffs.
  A menu quit sends `QUIT`. Unexpected helper EOF, transport errors and
  unsuccessful helper exits fail the core, including during permission setup.
  Rust uses cancellable nonblocking UI pipes: shutdown first drains queued
  writes and waits up to two seconds for EOF-driven exit, then cancels and
  joins both transport workers even if a pipe is blocked. A remaining owned
  child receives SIGTERM and another two-second wait. A timeout reports its
  PID without force-killing; child exit remains unconfirmed.
- Rust pumps AppKit events and explicitly registers a Quit AppleEvent handler.
  External AppleEvent delivery is initialized before the UI starts. Quit requests
  are acknowledged before orderly Rust shutdown, including during permission setup.
- A held lock under `~/Library/Application Support/tiny-switcher/` enforces one
  core per user. The UI inherits the same `instance.lock` file description
  and marks it close-on-exec so a surviving UI blocks relaunch and replacement
  until it exits. File presence alone does not mean the app is running.
- Rust prioritizes Accessibility setup, then attempts the actual active hotkey
  event tap. Passive-listening preflight does not gate that attempt. Input
  Monitoring appears when listening access is granted or a failed tap
  requires it. Rust reports both access checks to the menu;
  failed tap attempts are joined and retried at most every two seconds while
  permissions remain unchanged.

## Input, focus and discovery

### Switching phases

| Phase       | Event                                      | Result                                                   |
| ----------- | ------------------------------------------ | -------------------------------------------------------- |
| Idle        | Shortcut needs focus or inventory          | Preparing, with the original press queued first           |
| Idle        | Shortcut has candidates ready              | Active, with a fixed initial order                        |
| Preparing   | Further navigation or release              | Keep input in order until the initial read completes      |
| Preparing   | Ready, same foreground, within deadline    | Start the session and replay deferred input               |
| Active      | Change shortcut mode                       | Retire the snapshot and prepare or start its replacement  |
| Active      | Commit while navigation needs grid columns | Stay active until layout arrives; queue later gestures    |
| Active      | Commit ready                               | Return to idle before requesting activation               |
| Non-idle    | Escape, suspension or timeout              | Return to idle and retire the cancelled gesture           |

An empty initial list leaves the switcher idle. A failed activation does not
discard later queued gestures. Session state is separate from presentation:
an active session can still be hidden during the reveal delay.

### Input and presentation

Carbon `RegisterEventHotKey` registrations back the event tap for Cmd-Tab,
Cmd-Shift-Tab, Cmd-` and Cmd-Shift-`. During Secure Input, macOS dispatches these
registered shortcuts without exposing protected typing to the event tap.
The normal tap consumes switching chords before Carbon dispatch, avoiding
duplicate steps. Carbon callbacks stay on the AppKit main thread; modifier
state polling completes a Carbon-started selection when Command is released,
including when release preceded callback delivery. Held shortcuts use macOS
repeat timing. Arrow, Escape, Return and Cmd-W registrations exist only
during a selection. Cmd-W never repeats or ends the gesture.
The tap also checks modifier state every 100 ms during a hold. Two consecutive
samples without Command recover a release lost when Secure Input began.
After a left mouse-down during switching, subsequent input except Escape waits
at least 80 ms for outside clicks. For a requested visible panel, the core
also waits for a timestamp-matched layout reply ordered after any panel
relocation. It compares the tap's unflipped point with the frame in effect
at mouse-down, treating clicks before presentation as outside. AppKit acknowledges dispatch
after any tile action but before scrollbar tracking, which can last until
mouse-up. A missing reply cancels switching after two seconds.
The tap and AppKit correlate actions and dispatch receipts by Core Graphics
mouse event number. For unnumbered events, the nearest
press within 10 ms is eligible only if a retired press is not as close.
Physical presses and received mouse actions share increasing input sequences.
Autorepeat retains its originating press's sequence. A valid tile selection
retires older queued input and held shortcuts without cancelling newer presses.
Consuming an older terminal action does not cancel a newer Carbon hold.
When inventory changes replace the visible highlight, Swift acknowledges the
snapshot revision after drawing the panel. For Cmd-W and Return the core
converts HID key timestamps from Mach ticks to uptime nanoseconds with
`mach_timebase_info`. Carbon event times are already converted from seconds.
Return cannot confirm a replacement before that acknowledgment or if the
key press predates the draw. Command
release retains its survivor policy, and clicks identify their own targets.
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
visibility. Carbon shares its latest shortcut sequence so the tap can resume
suppression after Secure Input ends without taking over Command release.
The core acknowledges cycling only when applied, not while deferred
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

### Focus and discovery

An event-tap thread queues input without blocking on Accessibility (AX) calls
or IPC. Recoverable diagnostics use the bounded event queue; fatal diagnostics
are written after the tap stops. Rust observes `NSWorkspace` and AX notifications; window recency comes
from `AXFocusedWindowChanged`. Requested focus is verified, and transient focus
changes during switching do not replace the intended history. Unseen targets
use deterministic title/PID/ID ordering until focus is observed.
Workspace activation queues a fallback focused-window read. The core advances
one step per event batch, checks the frontmost PID before accepting the result
and discards pending work when newer foreground focus evidence arrives.
An unresolved foreground focus notification invalidates the current window
without changing its recency rank and schedules a fresh read.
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
the foreground app. Transient read failures get up to two further attempts,
at least two seconds apart. A messaging failure or stale AX element during
WindowServer ID resolution retries the whole read within that same budget.
Only Finder's desktop fallback treats a generic AX bridge failure as
windowless. Other applications retry rather than replacing observed focus.
New foreground focus evidence cancels outstanding
recovery for that app. Missed historical focus order is not reconstructed.
Recovering window-creation notifications also forces enumeration, even for
an app with a previously readable list. Activating a known application does
not by itself trigger a membership scan.
`FocusTransition` starts with an unconfirmed target. A matching observation
confirms it and updates `History`; the request itself never changes recency.
Confirmation does not end the guard. The guard ignores intermediate activations of other apps
(including Finder during Space changes). Rapid switching uses the last accepted
focus, not a transient frontmost app. Mouse clicks and non-switcher key presses
end the guard and queue a fresh focus read for the foreground app.
The two-second deadline reconciles remaining transitions with
fresh frontmost-app and focused-window reads. An earlier activation callback is
not sufficient: if the selected window did not retain focus, the actual focus
is recorded and the failed switch is reported.

Window switching names the target WindowServer ID when fronting its process,
rather than activating the application first and potentially visiting its
previous Space. Minimized windows are restored first. Between fronting the
process and raising the window with Accessibility, the core requests key
status using a mouse-down/up pair addressed to the selected window outside
its content. The pair is skipped while the left button is held, when the
AX inventory is incomplete or awaiting refresh, a visible nontransparent
normal WindowServer surface is unresolved, or any tracked window of the app has a nonstandard or
unknown subrole, since a click could dismiss a dialog.
For tile selection the core waits for the physical mouse button to come up
before committing, so the drag guard does not suppress key activation.
After 150 ms the core checks on-screen stacking order once. If another
app's normal, nontransparent window overlaps the selected window from above,
the core retries only `AXRaise`, using the freshly queried focused window
of the still-frontmost app. The retry expires after 500 ms and never
replays the key request. Stacking order does not update focus history.
If AX still reports a sibling as focused, consecutive gestures use
the raised and focused windows as a navigation pair while both are visible
in the foreground app. This does not change focus history or suppress a
verification failure. External input, app changes and closure retire the pair.

WindowServer IDs, owning PIDs and retained AX elements identify windows.
New switching sessions open from cached candidates without a full liveness
sweep. Reconciliation indexes retained windows by PID and WindowServer ID
so each cursor step checks only its target. Periodic checks yield between
liveness, individual subscriptions, minimized state and full-screen state.
Sweeps, new notifications, overdue retries, remote adoption and application
enumeration take turns sharing a 10 ms budget. Reads resume between AX calls
on the owning thread, rotating between sources even during partial reads.
Only a periodic sweep resets the maintenance clock on completion. Targeted
work such as subscribing a new window does not start a sweep. A confirmed
closure reaches history once; the tracker retains its exclusion separately
while WindowServer still lists the surface.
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
Cmd-W uses the red X action for the highlighted tile. The press must follow
panel presentation and any replacement highlight's draw receipt. The core
rechecks the target after refreshing the snapshot rather than closing a
replacement. The red X on an unresolved `[Application]` tile requests a normal
app quit. The core ignores it if windows have replaced the app tile. A
`[Closed]` tile sends a close instead, so a stale close cannot turn into an
unconditional quit. Before quitting from that tile, the core rechecks the AX
window list, focused and main windows, then refreshes WindowServer inventory.
Partial or unavailable `AXWindows` lists cannot establish closure.

Outside the switcher, the HID tap samples the foreground PID on Cmd-W using
the legacy Process Manager calls `GetFrontProcess` and `GetProcessPID`
without accessing AppKit. An unknown PID
or a mismatch with the foreground app at delivery skips the handoff.
Once the watched window closes, the tracker checks the source app's retained
windows and enumerates its windows again. When enumeration and queued events
have drained, the core refreshes WindowServer inventory and selects a target
in the same pass. After a complete empty AX enumeration, unresolved surfaces
can remain only if they predate the close and none are on screen. This
handoff rule does not change the stricter `[Closed]` classification.
If the tracked list is empty but AX is incomplete or surfaces still block
activation, the core schedules another enumeration after 100 ms without
extending the deadline.
Cancellation or the original two-second deadline ends the
handoff without abandoning the tracker's work.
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
including locks without a session-switch notification. Wake with a tracked
regular app already frontmost, or the next regular-app
activation, switcher shortcut or verified Cmd-W handoff queues every tracked app for refresh,
restarts discovery and invalidates the UI's ScreenCaptureKit inventory. A shortcut
can arrive after unlock while macOS still reports loginwindow as frontmost.
Recovery retires old scan cursors/backoff and capture results, not window recency
or valid displayed images. Closure exclusions are cleared, and AX handles
invalidated during recovery are retired without declaring their WindowServer
surfaces closed; cross-Space discovery can resolve fresh handles for them.
Suspending the workspace cancels an open switch or pending close handoff and
clears the current focus observation without discarding historical ranks.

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
SQLite validates each recovered copy before queries. A failed profile does
not prevent matches in healthy profiles. With an incomplete search, a miss
reports a read error and a same-origin fallback remains eligible for retry.
Unchanged snapshots are reused. Source databases are never opened for writing.

Firefox snapshots are limited to 16 profiles and 64 MiB in total. Each profile
gets an equal share of the remaining 250 ms snapshot budget, with unused time
carried forward. Copying checks cancellation between 64 KiB chunks; SQLite queries use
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
Overlay retirement and the three-second capture deadline request cancellation.
The worker keeps its slot until the native call returns, even across sessions.
While an overdue call is outstanding, waiting tiles report the delay.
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

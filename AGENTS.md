# tiny-switcher contributor rules

Read the current `AGENTS.md` before every task, including commit-only work
and after compaction. Never substitute memory, excerpts or summaries.
Before changes read `README.md` (behavior, binary install/uninstall); for
build or native changes also read `DEVELOPMENT.md` (source builds,
architecture, native APIs and checks).

## Changes and evidence

- Stay in scope. Reuse helpers and patterns; preserve unrelated changes,
  settings and external keys. Keep types and ownership clear, minimize casts
  and surface failures.
- Test changed behavior deterministically, not source text or constants.
  Where affected cover ordering, external focus, rapid input/releases,
  cancellation, empty lists, closed targets, stale previews and IPC framing.
- Distinguish compilation, unit tests, fixtures, signing and live results.
  Verify actual targets and displayed results for focus, full-screen,
  recency and previews; running processes and queued requests prove none.
  Report errors and acceptance gaps. Keep diagnostics local; logs and
  screenshots under `build/` are disposable.
- Update README limitations. Keep chronology in Git, pad Markdown tables
  and add planning/status files only on request.

## Architecture and ownership

- Keep **tiny-switcher** standalone, targeting current macOS only. Rust owns
  hotkeys, window tracking, selection, recency and lifecycle policy;
  Swift/AppKit alone handles overlay, platform UI and capture.
- Separate signing/install tools, self-tests and capture fixtures into
  nonshipping modules and targets. Ship runtime lifecycle helpers.
- Keep commands and IPC typed through execution. Validate newline-delimited
  JSON on stdin; preserve Unicode and partial frames. Reserve stdout for
  protocol, stderr for diagnostics. No shell interpolation or label delimiters.
- Verify native behavior before changes; document private APIs. Never guess
  attributes, identify by pointer or mask failure with silent fallbacks.
- Never unwind across FFI. Keep event taps short: no AX enumeration, UI
  startup, blocking capture or pipe writes. Keep AppKit on the main actor
  and serialize native handles on their owning thread.
- Check CF types before casting. Balance Create/Copy/Retain with RAII.
  Retire observers before callback contexts; wait for workers to exit.
- Bound queues and in-flight work. Fail or cancel on overflow/broken pipes;
  never abandon native work or children. Reject stale generations.
  EOF exits the UI; menu quit stops core and releases hotkeys; core failure
  must dismiss the overlay.

## Switching and previews

- Preserve README switching behavior. Track observed app/window focus,
  including mouse and external activation, never requests or stacking order.
  Document deterministic startup without inventing history. Prune closed
  windows and terminated apps.
- Use WindowServer ID, owner PID and retained AX references. Include regular
  apps across all Spaces regardless of visibility. List individual windows,
  or one app entry if none accessible. Preserve full-screen, maximized and
  minimized handling. Unknown isn't closed; failed title reads aren't untitled.
- Freeze session order. First forward selects the previous target; Shift
  reverses, Escape cancels, Command release commits once. Pair consumed key
  downs/ups. New windows replace app placeholders or append without moving
  selection. Preview/icon clicks commit on mouse-up; Return must never
  confirm an unseen replacement.
- Keep selection visible through overflow and overlays nonactivating at any
  window count. Show real captures, never icons as previews. Keep images and
  status stable during refresh; label denial, failure and retained old images.
- Bound capture concurrency and memory. Reject retired snapshots, hidden
  overlays and off-screen results. Preserve other valid captures across
  selection changes; release unused images.

## Build and tooling

- Use documented CMake targets; add missing routine targets, not wrappers,
  handwritten Makefiles or ad hoc bypasses. Keep lifecycle logic in native
  tools. Use native formatters; no interpreter dependencies in project
  tooling (assistant-only Bash/Python snippets are fine).
- Use explicit targets and named helper arguments. `cmake/` modules discover
  tools and set defaults only in setup functions, never on inclusion.
  Share only build settings, output roots and command environment. List
  sources and options explicitly in component `CMakeLists.txt`, never globs.
- Declare custom-command inputs, outputs and dependencies including compiler
  and packaging configuration. Pass argv as arrays/lists, preserving spaces;
  never concatenate commands or split flag strings.
- Parallelize targets in one configured build, never competing builds.
  Default only unset profiles to Debug; match Cargo and Swift to Debug/Release.
  Keep Rust, Swift and test outputs under `build/`; set Cargo target dir.
- Track `Cargo.lock`; update dependencies explicitly. Build/check `--locked`.
  At every Cargo invocation unset `MAKEFLAGS`, `MFLAGS`, `CARGO_MAKEFLAGS`
  via `cmake -E env`, never globally or via shell wrapper.
- Resolve tools/SDKs through selected Xcode; respect `DEVELOPER_DIR`, never
  change global `xcode-select`. Pass SDK explicitly to standalone `swiftc`.
  Align Rust, Swift and bundle architectures/deployment targets.
- Sign via CMake; keep identity in local cache only. Use stable approved
  development certificates, not ad hoc signing, for permission-sensitive runs.
- `check` must enforce Rust compilation/tests/lints, Swift compilation and
  behavioral tests, formatting and packaging. Fail on missing tools or skips.

### CMake formatting

- Tabs, multiline property blocks, list values below keywords even for one
  item. Indent argv under executables; keep options with values. End env
  options with `--` and align the executable with the env command.
- In `cmake_parse_arguments` keep `PARSE_ARGV 0` together; separate prefix
  and keyword lists. Preserve variable case. Prefer relative component
  sources; use absolute paths for exports and tools running elsewhere.

## Safety and operations

- Follow README signed launch and permissions. Identify the requesting
  process; only users approve. Never bypass restrictions or assume grants.
  Only explicit uninstall permits `tccutil reset All local.tiny-switcher`;
  never reset system-wide.
- Never weaken SIP, AMFI, signing or entitlements. Never inspect, print or
  commit credentials or keys. Keep outside checkout except explicit owner-only
  P12/password setup in ignored `build/signing/`; preserve across clean.
- Capture only project-owned test windows with valid metadata and signing,
  never unrelated desktop content.
- Run one owned core/UI pair. Verify ownership by child handle or a PID record
  checked against process identity; otherwise report unknown. Never stop by
  name or stale PID, or replace external instances. Confirm graceful exit before
  restart, overwrite or clean. On timeout retain diagnostics and ask before
  force-killing. Building doesn't update running processes.
- Held locks establish exclusivity, not file presence. Preserve inode and
  ownership; never unlink while contenders can hold a lock. Keep persistent
  runtime state outside build outputs.

## Repository hygiene

- Commit, install or publish only on explicit request. Before commit/amend
  reread this section, run formatting and relevant checks, and validate
  messages: lines at most 78 characters, blank lines separating subject,
  body and trailers, no `Co-authored-by:`. Proceed only when checks pass.
- No unrelated files or tools. Keep `.gitignore` minimal, sorted, comment-free
  and limited to generated artifacts; remove rules with their producers.
- Clean only `build/` after checking exact paths and symlinks. Preserve
  source, local configuration, runtime state and user data. Never recursively
  delete arbitrary output overrides. `git clean -dxff` requires explicit
  request, preview and preservation of needed local configuration.

# Project instructions

Read this file and `README.md` before making changes, and `DEVELOPMENT.md`
when changing build tooling or native behavior. This file owns contributor rules;
README owns user-facing functionality, binary installation and uninstall
instructions; DEVELOPMENT owns source builds, architecture, native API
dependencies and development checks.
Keep implementation chronology in Git history, not in documentation.

## Mandatory instruction check

- Read the current `AGENTS.md` before acting on each new task, including
  commit-only requests and after conversation compaction. Do not substitute
  memory, conversation summaries or previously loaded excerpts for this read.
- Before committing or amending, reread the repository hygiene rules and
  verify the proposed commit message against them, including line lengths and
  trailers. Do not commit until the applicable checks pass.

## Architecture constraints

- Keep the project standalone and branded as **tiny-switcher**.
- Target the current macOS release. Older releases do not require
  compatibility work or acceptance testing.
- Rust owns hotkeys, native window tracking, selection, recency and lifecycle
  policy. Swift/AppKit owns the overlay and platform UI/capture integration.
  Do not introduce another GUI toolkit.
- Keep build utilities and test fixtures in separate source modules and targets.
  Do not compile signing, installation tooling, self-tests or capture fixtures
  into shipped executables. Runtime lifecycle helpers stay with the app.
- Keep commands and IPC typed through execution. Use newline-delimited JSON
  over stdin with explicit validation, not interpolated shell commands or
  delimiter-sensitive labels. Preserve Unicode and partial-read framing;
  reserve stdout for protocol messages and stderr for diagnostics.
- Verify native API behavior before changing native integration.
  Document private-API dependencies. Do not add
  undocumented attribute guesses, pointer-address identities or silent fallback
  implementations to make a failing operation appear successful.

## Switching and UI invariants

- Record recency from observed app/window focus, including mouse-driven and
  external activation. A requested focus change is not evidence it succeeded.
  WindowServer stacking order is not focus history.
- Unknown pre-launch history must remain unknown; document deterministic
  startup ordering. Prune terminated apps and closed windows from history.
- Preserve candidate order during a switching session. The first forward step
  selects the previous target; Shift reverses, Escape cancels, and releasing
  Command commits once. Newly discovered windows may replace their app-only
  placeholder or append without changing the selected target.
  Pair consumed key-down and key-up events.
- Use stable WindowServer IDs with the owning PID and retained Accessibility
  references. Never use an AX pointer value as a window ID.
- Include regular apps from all Spaces; do not filter app eligibility by
  on-screen windows. Switch individual windows, retaining an app-only entry
  when none are accessible. Preserve full-screen, maximized and minimized
  handling; unknown windows must not be labeled closed.
  Distinguish genuinely untitled windows from failed title queries.
- Keep selected items visible when lists overflow. Native overlays must not
  steal focus from the target application or depend on the number of windows.
- A preview must be an actual capture, not an app icon. Label permission
  denial, capture failure and previous images retained after a failed refresh.
  Keep existing images and status stable while refreshing.
- Bound capture concurrency and memory. Reject results for retired snapshots,
  hidden overlays and off-screen tiles. Selection changes must not discard
  other tiles' valid captures. Release images when no longer needed.

## Build and tooling

- Build system is CMake-first with helper modules under `cmake/`.
- Keep targets explicit and helper arguments named.
  Including a helper module must not discover tools or mutate configuration;
  its setup function owns its tools and defaults.
- Keep shared configuration limited to build settings, output roots and command
  environment. Component source lists and options belong in component
  `CMakeLists.txt` files, not the root or source-discovery globs.
- Keep CMake declarative. Operational lifecycle logic belongs in native tools.
  Pass subprocess arguments as explicit arrays/CMake lists, including paths
  with spaces; do not concatenate shell commands or parse space-delimited flags.
- At every Cargo invocation boundary, unset `MAKEFLAGS`, `MFLAGS` and
  `CARGO_MAKEFLAGS` with `cmake -E env`. Do not alter the shared environment
  or introduce a shell-based Cargo wrapper.
- Routine operations go through CMake targets. Add a missing
  common target rather than bypassing the build graph with ad hoc commands.
  Do not add a handwritten Makefile or configure/build adapter.
- Default an unset build type to Debug; preserve an explicit Debug/Release
  selection. Keep Cargo and Swift profiles consistent. Use one configured
  build with parallel targets, not competing builds of the same tree.
- Keep `Cargo.lock` checked in and use `--locked` for builds and checks.
  Dependency updates are explicit. Keep generated Rust, Swift and test outputs
  under `build/`; explicitly set Cargo's target directory.
- Declare custom-command inputs, outputs and dependencies, including compiler
  and packaging configuration. Source changes must trigger the right rebuild.
- Discover Apple tools and SDKs through the selected Xcode environment.
  Respect `DEVELOPER_DIR`; never change global `xcode-select`.
  Pass the macOS SDK explicitly to standalone `swiftc`. Keep Rust, Swift and
  bundle architectures/deployment targets compatible.
- Signing belongs in CMake. Keep the developer's selected signing identity in
  the local CMake cache, not source-controlled account defaults or scripts.
  Use a stable approved development certificate for permission-sensitive
  runtime checks; ad-hoc signatures can lose their grants after rebuilds.
- Use the documented build/development commands. `check` must cover Rust compile checks,
  tests and linting, Swift compilation and behavioral tests, formatting and
  packaging. Missing tools or skipped required components must fail explicitly.
- Use native formatters such as rustfmt and Swift's formatter. Do not introduce
  Python or other interpreter dependencies into project build/tooling.
  Assistant-authored ad hoc scripts may use Bash or Python.

### CMake formatting

- Use tabs and multiline property blocks. Put list values below their keyword,
  including single values; keep each command option with its value.
- Indent argv below the executable. End environment options with `--`, then
  align the real executable with the environment command.
- In `cmake_parse_arguments`, keep `PARSE_ARGV 0` together and separate the
  prefix and keyword-list arguments. Preserve case-sensitive variable names.
- Keep relative component source declarations where supported; use absolute
  paths for exported artifacts and tools running in another directory.

## Code change rules

- Make surgical changes; do not broaden scope.
- Reuse existing helpers and patterns before adding new abstractions.
- Surface failures explicitly; do not silently swallow critical errors.
- Keep type safety and ownership clear; avoid unnecessary casts.
- Preserve unrelated worktree changes, user settings and external keys.
- Add focused, deterministic tests for changed behavior, not source-text
  patterns or trivial constants. Cover session ordering, external focus,
  rapid key/release sequences, cancellation, empty lists, closed targets,
  stale preview results and IPC framing where affected.

## Native concurrency and ownership

- Event-tap callbacks must stay short: no AX enumeration, UI startup, blocking
  capture, or pipe writes in the input callback. Never unwind across FFI.
- AppKit state belongs on the main actor/main thread. Serialize native handles
  on their owning thread and retain callback contexts until observers retire.
- Balance Create/Copy/Retain calls with release. Validate CF types before casts;
  use RAII rather than manual release paths scattered across early returns.
- Bound queues and in-flight work; overflow/broken pipes must explicitly fail
  or cancel. Cancellation must not abandon native operations or owned children.
- Retire observers before their callback context, wait for worker shutdown,
  and discard stale results by generation. Dropping a thread handle is not
  shutdown.
- UI EOF must terminate the helper. Quitting the menu-bar UI must stop the core
  and release hotkeys. Core failure must not leave a stale overlay running.

## Safety and operations

- Follow README's permission and signed-bundle launch guidance. Only the user
  approves permissions; never bypass restrictions or claim access
  was granted without evidence. Explain which process requires access.
- Do not reset permissions during setup or troubleshooting. Explicit uninstall
  may run `tccutil reset All local.tiny-switcher` for this app only; never perform
  a system-wide permission reset.
- Do not weaken SIP, AMFI, signing or entitlements to make a test pass.
  Keep credentials and signing keys outside the checkout; never inspect,
  print or commit their contents.
  The explicit local P12 setup is an exception: its owner-only P12/password pair
  lives in the ignored build directory's `signing/` folder and survives clean.
- Capture tests must use project-owned windows with valid bundle metadata and
  signing. Do not capture unrelated desktop contents for diagnostics.
- Run one owned core/UI pair during manual testing. Before a restart, stop and
  verify the previous owned instance; never silently replace an external one.
- Child handles or identity-checked PID records define ownership. Never kill
  by application name or stale PID, and never stop unrelated processes.
  Without ownership evidence, report unknown status.
- Graceful shutdown comes first. Confirm actual exit; retain diagnostic state
  on timeout and ask before force-killing. Do not automatically escalate.
- Held locks, not file presence, establish exclusivity. Preserve the lock's
  inode/ownership boundary; do not unlink a lock while contenders can hold it.
- Do not overwrite or clean executables while an owned instance is running.
  Build and launch are separate: a build does not update a running process.
  Keep runtime state outside build outputs when it must survive cleanup.

## Repository hygiene

- Do not add unrelated files or tooling.
- Do not commit unless explicitly requested.
- Do not add `Co-authored-by:` trailers to commit messages.
- Publishing and installing also require explicit requests.
- Keep `.gitignore` minimal, sorted and comment-free, with entries only for
  generated artifacts with an actual producer. Remove obsolete tooling and
  its rules together.
- Normal cleanup owns only `build/`. Validate exact paths and symlinks; preserve
  source, local configuration, runtime state and user data. Never recursively
  remove an arbitrary output override.
- `git clean -dxff` is destructive, not ordinary cleanup: it requires an
  explicit request, a preview and preservation of needed local configuration.
- Keep commit message lines at most 78 characters, with a blank line between
  subject/body/trailers. Run formatting and relevant checks before committing.
- Pad Markdown tables for readability in plain text.

## Evidence discipline

- Keep compile, unit-test, fixture, signing and live interactive results
  separate. None substitutes for another.
- Do not claim correct focus, full-screen coverage, recency or preview delivery
  merely because the code compiles, a process exists or a capture was queued.
  Verify the selected target and displayed result.
- Report remaining acceptance gaps and actual errors plainly.
- Build logs and screenshots under `build/` are disposable; keep diagnostics
  local and do not promise they survive cleanup.
- Keep README limitations current. Do not add planning/status files unless
  explicitly requested.

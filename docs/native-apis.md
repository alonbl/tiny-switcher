# Native macOS and browser interfaces

[Development guide](../DEVELOPMENT.md)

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
- `SLPSPostEventRecordTo` and the private `CGSEventRecord` layout: request
  key-window activation with paired off-content mouse events. Missing symbols
  and post failures are logged; AX raising and focus verification still run.
- `AXFullScreen`: supplies full-screen state for badges and capture routing.
  Read failures are logged and do not prevent window listing.
- Safari's favicon database schema and icon-file layout, and Firefox's
  `moz_pages_w_icons`, `moz_icons_to_pages` and `moz_icons` favicon tables.

These are compatibility risks, not supported Apple contracts. They may change
with OS or application updates.

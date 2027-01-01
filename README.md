# tiny-switcher

A macOS window switcher with recent-window ordering across applications and
Spaces. **Cmd-Tab** switches across applications; **Cmd-\`** switches between
windows of the frontmost application. Hold **Shift** to reverse, press **Escape**
to cancel, and release **Command** to switch.

**We currently recommend [building tiny-switcher locally from source](DEVELOPMENT.md#prerequisites).**
CI builds, including those distributed through GitHub Releases and Homebrew,
use a self-signed certificate rather than an Apple-issued Developer ID
Application certificate. Apple has not notarized these builds.

Binary builds support Apple Silicon on the current macOS release.
See [DEVELOPMENT.md](DEVELOPMENT.md) for architecture, signing and release
maintenance. Licensed under the [BSD 3-Clause License](LICENSE).

## Switching and previews

- **Cmd-Tab:** individual windows of regular running applications from every
  Space, including hidden, minimized and full-screen windows. Multiple Safari
  windows appear separately; browser tabs are not separate windows. Apps with
  no accessible windows retain one application entry.
- **Cmd-\`** (the physical grave key): windows of the frontmost application.
  While holding Command in Cmd-Tab, press **\`** to show only the highlighted
  app's windows and advance from the highlighted window. Hold Shift to go
  backward. If the highlighted tile has no window, the list stays unchanged.
  Keep holding Command and press **Tab** to continue one step from where
  you left the all-windows list, or **Shift-Tab** to go back one step.
- **Shift:** reverse direction. Release **Command** to switch.
- **Cmd-Esc:** press **Escape** while holding **Command** to dismiss the
  switcher without changing the active window. You can then release Command.
- The overlay appears only after holding **Command** for more than **200 ms**
  after the first switching shortcut. A quicker release switches without
  displaying the overlay; further cycling does not restart the delay.
- **Arrow keys:** navigate the tile grid. Left/Right move one tile, wrapping
  into the previous/next row. Up/Down move one row, wrapping at the top/bottom;
  a short final row uses its last available tile.
- While the switcher is preparing or open, ordinary typing and unrelated
  shortcuts are consumed instead of reaching the active app, even if you
  release Command before preparation finishes. Mouse clicks and scrolling
  are unchanged. Secure Input has the limitation described below.
- Both shortcuts follow observed window recency, including mouse-driven focus.
  The first forward step selects the previous target. Existing order stays
  fixed while cycling; newly discovered windows replace their app-only
  placeholder or append without changing the selection.
- Selecting a minimized window restores it; highlighting it does not.
  Selecting an app-only entry requests reopening, like clicking its Dock icon.
  The app decides whether to create a window. Finder remains included even
  when only its desktop is available.
- **Cmd-W in the visible switcher:** clicks the highlighted tile's red **X**.
  Keep holding Command to continue switching. Press W once per close;
  holding W does not repeat.
- When an app loses its last tracked window, its app-only tile moves to the
  bottom. If that window was highlighted, selection advances to the next
  remaining window, wrapping to the first if needed.
- **Outside the switcher:** Cmd-W passes through to the app. If Cmd-W or a
  left click closes the foreground app's last tracked window within two
  seconds, focus moves to the most recently used window of another app
  after Accessibility confirms an empty window list. Pre-existing off-screen
  surfaces can leave the app labeled **[Application]** without blocking this
  switch. New or visible unresolved windows still block it.
  It does not reopen windowless apps. Other key presses,
  mouse clicks, or switching apps cancel the pending handoff; save dialogs and
  cancelled closes do not cause a switch.
- Click a preview or its app icon to switch on mouse-up. The red **X** closes
  only that window. On **[Application]** and **[Closed]** tiles it requests
  a normal quit of the entire app. Closing preserves manual
  scrolling, but if the highlighted tile was visible, its replacement stays
  in view. Release Command to dismiss the
  switcher and activate the selected remaining window; Escape cancels.
  If the highlighted target is still closing, release waits up to two seconds
  for confirmation, then dismisses without reactivating that target.
  If the selected window disappears and only app tiles remain, release
  dismisses the switcher without reopening an app unless you select one.
  Press Return to confirm the highlighted tile. If it disappears before
  confirmation, the switcher dismisses without activating a replacement.
  Tiles update only when macOS confirms the change.
  Save prompts and refused closes do not remove tiles or force-quit apps.

The scrollable grid has per-tile titles and icons overlaid at the bottom-right.
Previews load as tiles become visible. Confirmed windowless apps show
**[Closed]**; unresolved app-only entries show **[Application]**. Minimized and
macOS full-screen badges appear at the bottom-left, not for ordinary maximized
windows or unknown state. Capture/permission errors appear inside the preview,
with details on hover. Refreshes keep existing content stable until a result
arrives; failed refreshes label retained images as previous captures.

Safari and Firefox tiles load local page favicons lazily, retaining the app icon
until one is available. An exact page match is preferred, then a same-site cached icon
(same scheme, hostname and port). No icons are downloaded. Hover over the icon
for its source or the reason it is unavailable.
Temporary cache or image-read failures retry while the switcher is open.
Previously loaded icons for the same page remain visible, with a tooltip
identifying the retained icon and failure. A detected page change clears the old icon.
Firefox reads the favicon caches of profiles registered in `profiles.ini`,
including custom profile locations. Its cache files are never modified.

## Menu and launch at login

The menu header shows the product version, build number and Git commit hash.
A `-dirty` suffix indicates tracked changes at build time. Click the version
row to copy those details for a bug report; the confirmation disappears after
two seconds. **Project on GitHub...** opens this repository.

A checkmark beside a permission means access is available. Input Monitoring
appears only when granted or needed for hotkeys. For **Browser favicons:
Full Disk Access...**, the checkmark means tiny-switcher can read Safari's
favicon cache, not that it has verified unrestricted disk access.

**Remove All Permissions...** asks for confirmation before resetting macOS
privacy decisions for tiny-switcher only. **Remove Permissions and Quit**
leaves the app installed and does not change Launch at Login. Reopening
tiny-switcher may prompt you for access again.

Automatic startup is off by default. Enable **Launch at Login** in the app menu
to start tiny-switcher when you log in; disable it to stop automatic startup.
A checkmark means enabled; a mixed mark means macOS approval is still needed.
**Login Items settings...** appears while approval is pending. Clicking the
mixed option cancels registration. Installation and updates do not enable
automatic startup or reset its preference.

## Homebrew

Homebrew installs the published release:

```bash
brew tap alonbl/tiny-switcher https://github.com/alonbl/tiny-switcher
brew install --cask alonbl/tiny-switcher/tiny-switcher
open /Applications/tiny-switcher.app
```

tiny-switcher runs in the menu bar, not a regular application window.
Keep one installed copy to avoid duplicate app registrations, and complete
[first-launch approval and permissions](#first-launch-and-permissions).

Quit tiny-switcher before upgrading:

```bash
brew update
brew upgrade --cask alonbl/tiny-switcher/tiny-switcher
```

## CI downloads

For a published release without Homebrew, download the application ZIP from
[GitHub Releases](https://github.com/alonbl/tiny-switcher/releases).
CI artifacts are development snapshots of individual `master` commits and may
contain changes that have not been released.

Open [Actions > Signed macOS artifacts](https://github.com/alonbl/tiny-switcher/actions/workflows/build-artifacts.yml),
select a successful **`master` build**, and download its
`tiny-switcher-macos-arm64-...` artifact. The separate
[Publish release workflow](https://github.com/alonbl/tiny-switcher/actions/workflows/release.yml)
reuses these signed builds and saves only a generated Homebrew cask as its
Actions artifact.

Extract the artifact and the application ZIP inside it. Quit tiny-switcher,
then copy `tiny-switcher.app` to `~/Applications` and open it. For a Release
download, extract just the application ZIP. Follow the same
[first-launch approval and permissions](#first-launch-and-permissions)
regardless of the installation method.

Actions artifacts require GitHub sign-in and expire after 14 days; published
Release assets do not expire with their source Actions artifacts.
Installation does not require the signing key, its password, or a source checkout.

## First launch and permissions

If Gatekeeper blocks launch, dismiss the warning with **Done**, then open
**System Settings > Privacy & Security >
Open Anyway** and confirm **Open**. **Done** alone does not launch the app.
Managed Macs may restrict this approval; follow your organization's policy.
Homebrew does not bypass Gatekeeper.

Grant permissions in **System Settings > Privacy & Security**:

- **System & App Protection Override** (macOS 27.3 or newer; **Accessibility** on
  older versions): use **Allow control of this Mac...** in the app menu, then
  enable tiny-switcher for window switching. If no prompt appears and the app
  is missing from the list, [add it manually](#adding-tiny-switcher-manually).
- **Input Monitoring:** grant access only if tiny-switcher requests it for
  hotkeys; a separate grant is not always needed.
- **Screen Recording:** use **Enable window previews...** in the app menu
  first, approve access in settings, then restart tiny-switcher.
- **Full Disk Access:** optional for Safari favicons. **Browser favicons:
  Full Disk Access...** opens Full Disk Access settings and checks whether
  Safari's cache is readable. [Add tiny-switcher manually](#adding-tiny-switcher-manually)
  if missing, enable it, then quit and reopen tiny-switcher. Switching and
  previews do not depend on this permission.

Without Screen Recording access, switching still works. When the switcher
detects permission loss, it clears existing previews and shows a permission
message instead. Ordinary capture failures retain the previous image.

### Adding tiny-switcher manually

On macOS 27.3 or newer, **System & App Protection Override** and **Full Disk
Access** are separate permissions. Each can show a similar warning. Approving
one does not grant the other.

1. Open the relevant permission page in **System Settings > Privacy & Security**.
2. Use the **Add (+)** button instead of dragging the app. In the file picker,
   press **Shift-Command-G** and enter `~/Applications/tiny-switcher.app`
   (or `/Applications/tiny-switcher.app` for Homebrew). Select the installed
   copy, not a download or build copy.
3. Review the warning. If you accept the access described, acknowledge each
   item with **OK** to enable the final **Allow** button. These are
   acknowledgments, not individual permission switches.

## Troubleshooting

| Symptom                        | What to check                                                                                                                          |
| ------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------- |
| macOS blocks launch            | Follow [first-launch approval](#first-launch-and-permissions). On a managed Mac, contact your administrator if approval is restricted. |
| App opens without a window     | Look for tiny-switcher in the menu bar. The switcher overlay appears when you use its shortcuts.                                       |
| Menu works, hotkeys do not     | Use **Allow control of this Mac...** and any Input Monitoring request in the app menu.                                                 |
| Switching works, previews fail | Enable window previews, approve Screen Recording, and restart. Hover over a tile's error for details; some windows cannot be captured. |

## Compatibility and limitations

- Some features depend on undocumented macOS interfaces and may break after
  OS updates. See [native dependencies](docs/native-apis.md#undocumented-dependencies).
- Focus history from before launch is unavailable; recency builds as you work.
- Apps with limited Accessibility support may have incomplete window lists.
  If a foreground app reports no focused window, tiny-switcher
  uses the app's recency for its only tracked window when that window is also
  its only visible normal window. If you switch away while an app is loading,
  its windows share the app's place in the list. Focusing one moves it ahead
  without sending the other startup windows to the end.
  Raising a dialog can leave keyboard focus on another window of the same app.
  While both remain visible, consecutive switches can cycle between them
  without treating the raised dialog as confirmed keyboard focus.
  An unavailable title keeps its last readable value or shows **Title unavailable**.
  **Untitled window** indicates a successfully read empty title.
  Startup discovery is progressive and can take several seconds for long-running
  apps with windows across Spaces. Unresolved windows are not labeled closed.
  The first shortcut waits up to two seconds for the frontmost application's
  initial window list. Escape cancels the wait; other apps continue loading.
- Protected, closed, minimized or otherwise unavailable windows may not be
  capturable. Full-screen capture routing requires readable full-screen state.
  If ScreenCaptureKit stops responding, previews wait for the outstanding
  request to finish. Switching still works.
- Cmd-\` uses a physical key code, not layout-aware shortcut configuration.
- Password fields can enable macOS Secure Input. Switching shortcuts use
  registered hotkeys in that mode without reading protected typing. Ordinary
  key observation, including the Cmd-W handoff, remains unavailable. Registered
  arrow, Escape, Return and in-switcher Cmd-W shortcuts still work, but
  protected typing cannot be blocked and may reach the active app while
  the overlay is visible.
- Missing UI layout feedback cancels switching after two seconds and reports
  an error instead of leaving keyboard input blocked.
- Quit tiny-switcher normally before replacing it. A restoration helper
  restores Apple's shortcuts if the core crashes; forcibly killing both
  processes can prevent that restoration. If helper shutdown times out, its
  PID is logged and restoration is unconfirmed; wait for it to exit before
  replacing the app. A UI shutdown timeout likewise logs its PID without
  force-killing it; wait for that process to exit before replacing the app.
- Safari favicons require an accessible page URL and a local cache entry.
  Private browsing, alternate profiles, start pages and Safari Technology Preview
  may retain app icons. Same-site icons may omit page-specific details.
- Firefox favicons require an accessible page URL and a cached raster image.
  SVG-only icons, private pages without cached icons, and unregistered profiles
  retain the app icon. Profiles are searched for an exact page match before
  same-site matches; the Accessibility URL does not identify the window's profile.

## Uninstall

Disable **Launch at Login** in the app menu and quit tiny-switcher.
To remove its privacy permissions, run this **before deleting the app**:

```bash
tccutil reset All local.tiny-switcher
```

This resets permissions **only for tiny-switcher**. If it fails, resolve the
reported error before removing the app.

For a Homebrew installation:

```bash
brew uninstall --cask --zap alonbl/tiny-switcher/tiny-switcher
```

`--zap` runs the login-item cleanup helper before removing the app. Normal
uninstall and upgrade skip this cleanup. Homebrew does not reset privacy
permissions itself. If the app has already been deleted and
Homebrew reports that the uninstall script does not exist, remove the remaining
Homebrew records with:

```bash
brew uninstall --cask --force alonbl/tiny-switcher/tiny-switcher
```

This skips the missing helper. Review **System Settings > General > Login Items**
for any remaining tiny-switcher startup entry.

For a downloaded binary, move `tiny-switcher.app` to the Trash. Remove any
additional extracted copies, including those in Downloads. Uninstalling
preserves the empty lock files under
`~/Library/Application Support/tiny-switcher/`.

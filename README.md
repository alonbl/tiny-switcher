# tiny-switcher

A macOS window switcher with recent-window ordering across applications and
Spaces. **Cmd-Tab** switches across applications; **Cmd-\`** switches between
windows of the frontmost application. Hold **Shift** to reverse, press **Escape**
to cancel, and release **Command** to switch.

Binary builds support Apple Silicon on macOS 14 or newer. Source builds,
architecture, signing, and release maintenance are documented in
[DEVELOPMENT.md](DEVELOPMENT.md). Licensed under the [BSD 3-Clause License](LICENSE).

## Homebrew

```bash
brew tap alonbl/tiny-switcher https://github.com/alonbl/tiny-switcher
brew install --cask alonbl/tiny-switcher/tiny-switcher
open /Applications/tiny-switcher.app
```

tiny-switcher runs in the menu bar, not a regular application window.
Keep one installed copy to avoid duplicate app registrations.

Builds are self-signed, not Apple-notarized. If Gatekeeper blocks launch, dismiss
the warning with **Done**, then open **System Settings > Privacy & Security >
Open Anyway** and confirm **Open**. **Done** alone does not launch the app.
Managed Macs may restrict this approval; follow your organization's policy.
Homebrew does not bypass Gatekeeper.

Grant **Accessibility** access for switching. Use **Enable window previews...**
in the app menu to request **Screen Recording** access, then restart after
approval. **Input Monitoring** is requested only if needed for hotkeys.
**Full Disk Access** is optional for Safari favicons; switching and previews do
not require it. Enable **Launch at Login** in the menu for automatic startup.

Quit tiny-switcher before upgrading:

```bash
brew update
brew upgrade --cask alonbl/tiny-switcher/tiny-switcher
```

## CI downloads

Open [Actions > Signed macOS artifacts](https://github.com/alonbl/tiny-switcher/actions/workflows/build-artifacts.yml),
select a successful run, and download its `tiny-switcher-macos-arm64-...`
artifact. Extract the artifact and the application ZIP inside it. Quit
tiny-switcher, then copy `tiny-switcher.app` to `~/Applications` and open it.
The same Gatekeeper approval and permissions described above apply.

Actions artifacts require GitHub sign-in and expire after 14 days. Published
application ZIPs are also available from
[GitHub Releases](https://github.com/alonbl/tiny-switcher/releases).
Installation does not require the signing key, its password, or a source checkout.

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
brew uninstall --cask alonbl/tiny-switcher/tiny-switcher
```

Homebrew runs the login-item cleanup helper and removes the app; it does not
reset privacy permissions itself. If the app has already been deleted and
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

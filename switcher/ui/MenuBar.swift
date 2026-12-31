import AppKit
import ServiceManagement

@MainActor
final class MenuBarController: NSObject, NSMenuDelegate {
  let status: NSStatusItem
  let notice = NSMenuItem(title: "", action: nil, keyEquivalent: "")
  private(set) var noticeDismissalTask: Task<Void, Never>?
  let controlPermission = NSMenuItem(
    title: "Allow control of this Mac...", action: nil, keyEquivalent: "")
  let inputPermission = NSMenuItem(
    title: "Input Monitoring settings...", action: nil, keyEquivalent: "")
  let previewPermission = NSMenuItem(
    title: "Enable window previews...", action: nil, keyEquivalent: "")
  private let faviconPermission = NSMenuItem(
    title: "Browser favicons: Full Disk Access...", action: nil, keyEquivalent: "")
  private var showFaviconResult = false
  let launchAtLogin = NSMenuItem(
    title: "Launch at Login", action: nil, keyEquivalent: "")
  let loginSettings = NSMenuItem(
    title: "Login Items settings...", action: nil, keyEquivalent: "")
  let versionDescription =
    "tiny-switcher \(BuildInfo.version) (build \(BuildInfo.build), \(BuildInfo.revision))"
  private let pasteboard: NSPasteboard
  private let loginItem: any LoginItemManaging
  private let capture: any WindowCapturing
  private(set) var previewPermissionTask: Task<Void, Never>?
  private let openURL: (URL) -> Bool
  private let confirmReset: (NSAlert) -> NSApplication.ModalResponse
  private let output: ResponseOutput
  private let onNotice: (String?) -> Void

  init(
    capture: any WindowCapturing, loginItem: any LoginItemManaging, pasteboard: NSPasteboard,
    openURL: @escaping (URL) -> Bool, output: ResponseOutput,
    confirmReset: @escaping (NSAlert) -> NSApplication.ModalResponse = { $0.runModal() },
    onNotice: @escaping (String?) -> Void
  ) {
    self.capture = capture
    self.loginItem = loginItem
    self.pasteboard = pasteboard
    self.openURL = openURL
    self.confirmReset = confirmReset
    self.output = output
    self.onNotice = onNotice
    status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    super.init()
    status.button?.image = NSImage(
      systemSymbolName: "rectangle.on.rectangle", accessibilityDescription: "tiny-switcher")
    status.button?.setAccessibilityLabel("tiny-switcher")
    let menu = NSMenu(title: "tiny-switcher")
    menu.autoenablesItems = false
    menu.delegate = self
    let title = menu.addItem(
      withTitle: versionDescription,
      action: #selector(copyVersionInformation),
      keyEquivalent: "")
    title.target = self
    title.image = NSImage(
      systemSymbolName: "doc.on.doc", accessibilityDescription: "Copy Version Information")
    title.toolTip = "Copy Version Information"
    let projectPage = menu.addItem(
      withTitle: "Project on GitHub...", action: #selector(openProjectPage), keyEquivalent: "")
    projectPage.target = self
    notice.isEnabled = false
    notice.isHidden = true
    menu.addItem(notice)
    menu.addItem(.separator())
    controlPermission.action = #selector(openAccessibility)
    controlPermission.target = self
    controlPermission.toolTip = "Turn on tiny-switcher under \(Self.controlSettingsName)."
    menu.addItem(controlPermission)
    inputPermission.action = #selector(openInputMonitoring)
    inputPermission.target = self
    inputPermission.isHidden = true
    menu.addItem(inputPermission)
    previewPermission.action = #selector(enablePreviews)
    previewPermission.target = self
    menu.addItem(previewPermission)
    faviconPermission.action = #selector(openFaviconAccess)
    faviconPermission.target = self
    faviconPermission.toolTip = "Checked when tiny-switcher can read Safari's favicon cache."
    menu.addItem(faviconPermission)
    let reset = menu.addItem(
      withTitle: "Remove All Permissions...", action: #selector(removePermissions),
      keyEquivalent: "")
    reset.target = self
    menu.addItem(.separator())
    launchAtLogin.action = #selector(toggleLaunchAtLogin)
    launchAtLogin.target = self
    menu.addItem(launchAtLogin)
    loginSettings.action = #selector(openLoginSettings)
    loginSettings.target = self
    menu.addItem(loginSettings)
    menu.addItem(.separator())
    let quit = menu.addItem(
      withTitle: "Quit tiny-switcher", action: #selector(quit), keyEquivalent: "q")
    quit.target = self
    status.menu = menu
    refreshLoginItem()
  }

  func menuWillOpen(_ menu: NSMenu) {
    refreshLoginItem()
    previewPermission.state = capture.allowed ? .on : .off
    output.send(.requestFaviconAccess)
  }

  @objc private func copyVersionInformation() {
    pasteboard.clearContents()
    guard pasteboard.setString(versionDescription, forType: .string) else {
      showNotice("Cannot copy version information to the clipboard.")
      return
    }
    showNotice("Version information copied.")
    noticeDismissalTask = Task { [weak self] in
      do {
        try await Task.sleep(for: .seconds(2))
        guard !Task.isCancelled else { return }
        self?.clearNotice()
      } catch is CancellationError {
        return
      } catch {
        log("Cannot dismiss the copy confirmation: \(error)")
      }
    }
  }

  @objc private func openProjectPage() {
    guard let url = URL(string: "https://github.com/alonbl/tiny-switcher"), openURL(url) else {
      showNotice("Cannot open the GitHub project page.")
      return
    }
  }

  private func refreshLoginItem() {
    launchAtLogin.isEnabled = true
    launchAtLogin.toolTip = nil
    loginSettings.isHidden = true
    switch loginItem.status {
    case .enabled: launchAtLogin.state = .on
    case .notRegistered, .notFound: launchAtLogin.state = .off
    case .requiresApproval:
      loginSettings.isHidden = false
      launchAtLogin.state = .mixed
      launchAtLogin.toolTip =
        "Awaiting approval in Login Items settings. Click to disable the pending registration."
    @unknown default:
      launchAtLogin.state = .off
      launchAtLogin.isEnabled = false
      launchAtLogin.toolTip = "macOS returned an unknown login-item state."
    }
  }

  @objc private func openLoginSettings() {
    loginItem.openSettings()
  }

  @objc func toggleLaunchAtLogin() {
    defer { refreshLoginItem() }
    do {
      switch loginItem.status {
      case .enabled, .requiresApproval:
        try loginItem.disable()
        showNotice("Launch at login disabled.")
      case .notRegistered, .notFound:
        try loginItem.register()
        switch loginItem.status {
        case .enabled:
          showNotice("Launch at login enabled.")
        case .requiresApproval:
          showNotice("Approve tiny-switcher in Login Items settings to launch at login.")
          loginItem.openSettings()
        default:
          throw UiError("macOS has not enabled launch at login.")
        }
      @unknown default:
        throw UiError("macOS returned an unknown login-item state.")
      }
    } catch {
      showNotice("Cannot change launch at login: \(error)")
    }
  }

  @objc func enablePreviews() {
    guard previewPermissionTask == nil else { return }
    showNotice("Requesting Screen Recording access...")
    previewPermissionTask = Task { [weak self] in
      guard let self else { return }
      defer { previewPermissionTask = nil }
      do {
        try await capture.requestAccess()
        previewPermission.state = capture.allowed ? .on : .off
        showNotice(
          previewPermission.state == .on
            ? "Screen Recording access is available."
            : "Enable tiny-switcher in Screen Recording settings, then restart.")
      } catch {
        previewPermission.state = capture.allowed ? .on : .off
        showNotice("Screen Recording request failed: \(error)")
      }
      openPrivacy("Privacy_ScreenCapture")
    }
  }

  // macOS 27.3 renamed this page; its "Accessibility" page now lists only assistive apps.
  static var controlSettingsName: String {
    if #available(macOS 27.3, *) { return "System & App Protection Override" }
    return "Accessibility"
  }

  @objc private func openAccessibility() {
    output.send(.requestAccessibility) { [weak self] in self?.openPrivacy("Privacy_Accessibility") }
  }

  @objc private func openInputMonitoring() {
    output.send(.requestInputMonitoring) { [weak self] in self?.openPrivacy("Privacy_ListenEvent") }
  }

  @objc private func openFaviconAccess() {
    guard output.send(.requestFaviconAccess) else { return }
    showFaviconResult = true
    showNotice("Checking Safari favicon cache access...")
    openPrivacy("Privacy_AllFiles")
  }

  func reportFaviconAccess(_ available: Bool) {
    faviconPermission.state = available ? .on : .off
    guard showFaviconResult else { return }
    showFaviconResult = false
    if available {
      showNotice("Safari favicon cache is readable.")
    } else {
      showNotice(
        "Cannot read Safari's favicon cache. Add tiny-switcher in Full Disk Access, enable it, then restart."
      )
    }
  }

  private func openPrivacy(_ pane: String) {
    guard
      let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(pane)"),
      openURL(url)
    else {
      log("Cannot open \(pane) settings")
      return
    }
  }

  @objc private func removePermissions() {
    let alert = NSAlert()
    alert.alertStyle = .warning
    alert.messageText = "Remove all privacy permissions for tiny-switcher?"
    alert.informativeText = """
      tiny-switcher will quit. You'll need to grant access again the next time you use it. \
      Other apps and Launch at Login won't be affected.
      """
    alert.addButton(withTitle: "Cancel").keyEquivalent = "\r"
    let remove = alert.addButton(withTitle: "Remove Permissions and Quit")
    remove.hasDestructiveAction = true
    remove.keyEquivalent = ""
    guard confirmReset(alert) == .alertSecondButtonReturn else { return }
    if output.send(.resetPermissions) {
      showNotice("Removing tiny-switcher permissions...")
    }
  }

  @objc private func quit() {
    if output.send(.quit) {
      output.finish { NSApplication.shared.terminate(nil) }
    }
  }

  func clearNotice() {
    noticeDismissalTask?.cancel()
    noticeDismissalTask = nil
    onNotice(nil)
    notice.isHidden = true
    notice.title = ""
    notice.toolTip = nil
  }

  func showNotice(_ message: String) {
    noticeDismissalTask?.cancel()
    noticeDismissalTask = nil
    notice.isHidden = false
    notice.title = String(message.prefix(100))
    notice.toolTip = message
    log(message)
    onNotice(message)
  }
}

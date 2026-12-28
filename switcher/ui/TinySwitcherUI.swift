import AppKit
import ServiceManagement

final class OverlayPanel: NSPanel {
  override var canBecomeKey: Bool { false }
  override var canBecomeMain: Bool { false }
}

final class FlippedView: NSView {
  override var isFlipped: Bool { true }
}

@MainActor
final class SwitcherUI: NSObject, NSApplicationDelegate, NSMenuDelegate {
  let panel: OverlayPanel
  let scroll = NSScrollView()
  let rows = FlippedView()
  let panelMessage = NSTextField(wrappingLabelWithString: "")
  let status: NSStatusItem
  let notice = NSMenuItem(title: "", action: nil, keyEquivalent: "")
  var noticeDismissalTask: Task<Void, Never>?
  let inputPermission = NSMenuItem(
    title: "Input Monitoring settings...", action: nil, keyEquivalent: "")
  let launchAtLogin = NSMenuItem(
    title: "Launch at Login", action: nil, keyEquivalent: "")
  let loginSettings = NSMenuItem(
    title: "Login Items settings...", action: nil, keyEquivalent: "")
  let versionDescription =
    "tiny-switcher \(BuildInfo.version) (build \(BuildInfo.build), \(BuildInfo.revision))"
  let pasteboard: NSPasteboard
  let loginItem: any LoginItemManaging
  let capture: any WindowCapturing
  var previewPermissionTask: Task<Void, Never>?
  let openURL: (URL) -> Bool
  var generation: UInt64 = 0
  var pending: [WindowCard] = []
  var inFlight: WindowCard?
  var capturing = false
  var visible = false
  private var prepared = false
  var cards: [WindowCard] = []
  var selectedIndex = 0
  var mode: SwitcherMode?
  private var refreshTimer: Timer?
  private var readinessSent = false
  var sessionGeneration: UInt64 = 0
  private var renderedSessionGeneration: UInt64 = 0
  let responseOutput: (Data) throws -> Void
  private let faviconImages = FaviconImages()
  private var cardsByIdentity: [Entry.Identity: WindowCard] = [:]
  private var columns = 1
  private var gridSize: NSSize = .zero
  private var requestedFrame: NSRect = .zero
  private var reportedLayout: LayoutResponse?

  init(
    capture: any WindowCapturing,
    loginItem: any LoginItemManaging = LoginItem(),
    pasteboard: NSPasteboard = .general,
    openURL: @escaping (URL) -> Bool = { NSWorkspace.shared.open($0) },
    responseOutput: @escaping (Data) throws -> Void = {
      try FileHandle.standardOutput.write(contentsOf: $0)
    }
  ) {
    self.capture = capture
    self.loginItem = loginItem
    self.pasteboard = pasteboard
    self.openURL = openURL
    self.responseOutput = responseOutput
    panel = OverlayPanel(
      contentRect: NSRect(x: 0, y: 0, width: 820, height: 470),
      styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    super.init()
    panel.title = "tiny-switcher"
    panel.isReleasedWhenClosed = false
    panel.isOpaque = true
    panel.backgroundColor = .windowBackgroundColor
    panel.level = .statusBar
    panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
    panel.hidesOnDeactivate = false
    panel.hasShadow = true
    panel.ignoresMouseEvents = false
    guard let content = panel.contentView else { fatalError("Panel content view missing") }
    scroll.hasVerticalScroller = true
    scroll.drawsBackground = false
    scroll.documentView = rows
    content.addSubview(scroll)
    panelMessage.font = .systemFont(ofSize: 14, weight: .semibold)
    panelMessage.maximumNumberOfLines = 3
    panelMessage.alignment = .center
    panelMessage.isHidden = true
    panelMessage.wantsLayer = true
    panelMessage.layer?.backgroundColor =
      NSColor.windowBackgroundColor.withAlphaComponent(0.95).cgColor
    panelMessage.layer?.cornerRadius = 8
    content.addSubview(panelMessage)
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
    let accessibility = menu.addItem(
      withTitle: "Allow control of this Mac...", action: #selector(openAccessibility),
      keyEquivalent: "")
    accessibility.target = self
    accessibility.toolTip = "Turn on tiny-switcher under \(Self.controlSettingsName)."
    inputPermission.action = #selector(openInputMonitoring)
    inputPermission.target = self
    inputPermission.isHidden = true
    menu.addItem(inputPermission)
    let permission = menu.addItem(
      withTitle: "Enable window previews...", action: #selector(enablePreviews), keyEquivalent: "")
    permission.target = self
    let faviconPermission = menu.addItem(
      withTitle: "Browser favicons: Full Disk Access...", action: #selector(openFaviconAccess),
      keyEquivalent: "")
    faviconPermission.target = self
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

  func applicationDidFinishLaunching(_ notification: Notification) {
    if !readinessSent {
      readinessSent = send(.ready)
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
        showNotice(
          capture.allowed
            ? "Screen Recording access is available."
            : "Enable tiny-switcher in Screen Recording settings, then restart.")
      } catch {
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
    guard send(.requestAccessibility) else { return }
    openPrivacy("Privacy_Accessibility")
  }

  @objc private func openInputMonitoring() {
    guard send(.requestInputMonitoring) else { return }
    openPrivacy("Privacy_ListenEvent")
  }

  @objc private func openFaviconAccess() {
    guard send(.requestFaviconAccess) else { return }
    showNotice("Checking Safari favicon cache access...")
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

  @objc private func quit() {
    send(.quit)
    NSApplication.shared.terminate(nil)
  }

  func receive(_ message: Message) throws {
    try message.validate()
    switch message {
    case .prepare(let mode, let selected, let entries, let generation):
      sessionGeneration = generation
      prepare(mode: mode, entries: entries, selected: selected)
    case .show(let mode, let selected, let entries, let generation):
      sessionGeneration = generation
      show(mode: mode, entries: entries, selected: selected)
    case .hide: hide()
    case .resetPreviews: resetPreviews()
    case .permissions(let required):
      inputPermission.isHidden = !required
    case .error(let text): showError(text)
    case .notice(let text): showNotice(text)
    case .favicons(let generation, let icons):
      if prepared, generation == sessionGeneration {
        for icon in icons {
          let identity = Entry.Identity(pid: icon.pid, windowID: icon.windowID)
          cardsByIdentity[identity]?.favicon(icon, images: faviconImages)
        }
      }
    case .faviconAccess(let available):
      if available {
        showNotice("Safari favicon cache is readable.")
      } else {
        showNotice(
          "Cannot read Safari's favicon cache. Add tiny-switcher in Full Disk Access, enable it, then restart."
        )
        openPrivacy("Privacy_AllFiles")
      }
    }
  }

  @discardableResult
  func send(_ response: UiResponse) -> Bool {
    do {
      try responseOutput(response.encoded())
      return true
    } catch {
      showNotice("Cannot send UI response: \(error)")
      return false
    }
  }

  private func sendMouseAction(_ command: MouseCommand, card: WindowCard, generation: UInt64) {
    guard visible, generation == sessionGeneration, cardsByIdentity[card.entry.identity] === card
    else { return }
    send(
      .mouse(
        MouseAction(
          command: command, generation: generation, pid: card.entry.pid,
          windowID: card.entry.windowID)))
  }

  private func panelFrame() -> NSRect {
    let screen =
      NSScreen.screens.first(where: { NSMouseInRect(NSEvent.mouseLocation, $0.frame, false) })
      ?? NSScreen.main
    let area = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1024, height: 768)
    let width = min(1440, area.width - 40)
    let height = min(720, area.height - 40)
    return NSRect(x: area.midX - width / 2, y: area.midY - height / 2, width: width, height: height)
  }

  private func layoutPanel(_ frame: NSRect) {
    panel.setFrame(frame, display: false)
    let width = frame.width
    let height = frame.height
    scroll.frame = NSRect(x: 16, y: 16, width: width - 32, height: height - 32)
    panelMessage.frame = NSRect(x: 24, y: height / 2 - 30, width: width - 48, height: 60)
  }

  func render(mode: SwitcherMode, entries: [Entry], selected: Int) {
    let newSession = self.mode != mode || renderedSessionGeneration != sessionGeneration
    let frame = panelFrame()
    panelMessage.isHidden = true
    // AppKit can round the requested panel origin to whole points.
    if !newSession, !entries.isEmpty, frame == requestedFrame, gridSize == scroll.contentSize,
      entries.elementsEqual(cards, by: { $0 == $1.entry })
    {
      if selectedIndex != selected {
        cards[selectedIndex].select(false)
        selectedIndex = selected
        cards[selected].select(true)
        rows.scrollToVisible(cards[selected].frame)
      }
      return
    }
    let previousSelection =
      cards.indices.contains(selectedIndex) ? cards[selectedIndex].entry.identity : nil
    let revealSelection =
      newSession || previousSelection == nil
      || (entries.indices.contains(selected)
        && entries[selected].identity != previousSelection
        && entries.contains { $0.identity == previousSelection })
    requestedFrame = frame
    layoutPanel(frame)
    if newSession {
      generation &+= 1
      pending.removeAll()
      capture.clear()
      for card in cards {
        card.clearPreview()
        card.clearFavicon()
        card.removeFromSuperview()
      }
      cards.removeAll()
      cardsByIdentity.removeAll()
    }
    let token = sessionGeneration
    cards = entries.map { entry in
      if let card = cardsByIdentity.removeValue(forKey: entry.identity) {
        if card.entry != entry { card.update(entry) }
        return card
      } else {
        let card = WindowCard(entry: entry)
        card.onFaviconRetry = { [weak self] in
          guard let self, self.prepared, self.sessionGeneration == token else { return }
          self.send(.retryFavicons(generation: token))
        }
        card.onSelect = { [weak self, weak card] in
          guard let card else { return }
          self?.sendMouseAction(.select, card: card, generation: token)
        }
        card.onClose = { [weak self, weak card] in
          guard let card else { return }
          self?.sendMouseAction(.close, card: card, generation: token)
        }
        rows.addSubview(card)
        return card
      }
    }
    for card in cardsByIdentity.values {
      card.clearPreview()
      card.clearFavicon()
      card.removeFromSuperview()
    }
    cardsByIdentity = Dictionary(uniqueKeysWithValues: cards.map { ($0.entry.identity, $0) })
    pending.removeAll { cardsByIdentity[$0.entry.identity] !== $0 }
    renderedSessionGeneration = sessionGeneration
    self.mode = mode
    selectedIndex = selected
    let gap: CGFloat = 10
    let cardHeight: CGFloat = 180
    gridSize = scroll.contentSize
    let width = gridSize.width
    let columns = max(1, Int((width + gap) / 200))
    self.columns = columns
    let cardWidth = (width - CGFloat(columns - 1) * gap) / CGFloat(columns)
    let rowCount = (cards.count + columns - 1) / columns
    rows.frame = NSRect(
      x: 0, y: 0, width: width,
      height: max(scroll.contentSize.height, CGFloat(rowCount) * (cardHeight + gap) - gap))
    for (index, card) in cards.enumerated() {
      card.frame = NSRect(
        x: CGFloat(index % columns) * (cardWidth + gap),
        y: CGFloat(index / columns) * (cardHeight + gap),
        width: cardWidth, height: cardHeight)
      card.select(index == selected)
      card.layoutSubtreeIfNeeded()
    }
    guard !entries.isEmpty else {
      panelMessage.stringValue = "No remaining windows. Press Escape to close the switcher."
      panelMessage.toolTip = panelMessage.stringValue
      panelMessage.isHidden = false
      return
    }
    if revealSelection { rows.scrollToVisible(cards[selected].frame) }
  }

  private func prepare(mode: SwitcherMode, entries: [Entry], selected: Int) {
    clearNotice()
    render(mode: mode, entries: entries, selected: selected)
    prepared = true
    let layout = LayoutResponse(generation: sessionGeneration, columns: columns)
    if layout != reportedLayout, send(.layout(layout)) { reportedLayout = layout }
  }

  func show(mode: SwitcherMode, entries: [Entry], selected: Int) {
    prepare(mode: mode, entries: entries, selected: selected)
    visible = true
    panel.orderFrontRegardless()
    requestPreviews()
    if refreshTimer == nil {
      refreshTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
        MainActor.assumeIsolated {
          self?.requestPreviews()
        }
      }
    }
  }

  func requestPreviews() {
    guard visible, !cards.isEmpty else { return }
    let viewport = scroll.documentVisibleRect
    let allowed = capture.allowed
    let now = ProcessInfo.processInfo.systemUptime
    var eligible: [WindowCard] = []
    for card in cards {
      guard viewport.intersects(card.frame) else {
        card.retireOffscreenPreview()
        continue
      }
      guard card.entry.windowID != nil else { continue }
      guard allowed else {
        card.denyPreview()
        continue
      }
      if card !== inFlight && (card.lastAttempt == nil || now - (card.lastAttempt ?? now) >= 3) {
        eligible.append(card)
      }
    }
    let selected = cards[selectedIndex]
    pending = eligible.sorted {
      if ($0.lastAttempt == nil) != ($1.lastAttempt == nil) { return $0.lastAttempt == nil }
      if ($0 === selected) != ($1 === selected) { return $0 === selected }
      return ($0.lastAttempt ?? 0) < ($1.lastAttempt ?? 0)
    }
    guard !capturing, !pending.isEmpty else { return }
    capturing = true
    Task {
      while !pending.isEmpty {
        let card = pending.removeFirst()
        guard visible, let id = card.entry.windowID else { continue }
        let token = generation
        let revision = card.previewRevision
        inFlight = card
        defer { inFlight = nil }
        card.lastAttempt = ProcessInfo.processInfo.systemUptime
        if card.preview.image == nil && card.lastError == nil {
          card.status("Loading preview...")
        }
        do {
          let image = try await capture.image(
            pid: card.entry.pid, id: id, fullscreen: card.entry.fullscreen)
          guard visible, generation == token, card.previewRevision == revision,
            cardsByIdentity[card.entry.identity] === card,
            scroll.documentVisibleRect.intersects(card.frame)
          else { continue }
          card.preview.image = NSImage(cgImage: image, size: .zero)
          card.lastError = nil
          card.status(nil)
        } catch {
          guard visible, generation == token, card.previewRevision == revision,
            cardsByIdentity[card.entry.identity] === card,
            scroll.documentVisibleRect.intersects(card.frame)
          else { continue }
          let message = "Preview unavailable: \(error)"
          if card.lastError != message { log("Capture \(card.entry.pid)/\(id): \(error)") }
          card.lastError = message
          let detail = (error as? UiError)?.description ?? error.localizedDescription
          card.status(
            card.preview.image == nil ? "Preview unavailable" : "Previous capture", detail: detail)
          card.previewMessage.toolTip = message
        }
      }
      capturing = false
    }
  }

  private func resetPreviews() {
    generation &+= 1
    capture.clear()
    for card in cards { card.lastAttempt = nil }
    requestPreviews()
  }

  func hide() {
    reportedLayout = nil
    prepared = false
    visible = false
    mode = nil
    generation &+= 1
    pending.removeAll()
    refreshTimer?.invalidate()
    refreshTimer = nil
    for card in cards {
      card.clearPreview()
      card.clearFavicon()
    }
    capture.clear()
    panel.orderOut(nil)
    clearNotice()
  }

  private func clearNotice() {
    noticeDismissalTask?.cancel()
    noticeDismissalTask = nil
    panelMessage.isHidden = true
    notice.isHidden = true
    notice.title = ""
    notice.toolTip = nil
  }

  func showError(_ message: String) {
    hide()
    showNotice(message)
  }

  func showNotice(_ message: String) {
    noticeDismissalTask?.cancel()
    noticeDismissalTask = nil
    notice.isHidden = false
    notice.title = String(message.prefix(100))
    notice.toolTip = message
    log(message)
    if visible {
      panelMessage.stringValue = message
      panelMessage.toolTip = message
      panelMessage.isHidden = false
    }
  }

}

import AppKit

@MainActor
final class CloseButton: NSButton {
  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

@MainActor
final class WindowCard: NSView {
  static let iconSide: CGFloat = 48
  private(set) var entry: Entry
  private(set) var previewRevision: UInt64 = 0
  private enum PreviewState { case idle, active, denied }
  private var previewState = PreviewState.idle
  let preview = NSImageView()
  let previewMessage = NSTextField(wrappingLabelWithString: "")
  let closedSymbol = NSImageView()
  let stateBadge = NSImageView()
  let title = NSTextField(wrappingLabelWithString: "")
  let iconBacking = NSView()
  let icon = NSImageView()
  let browserBadge = NSImageView()
  var appIcon: NSImage?
  private var faviconTask: Task<Void, Never>?
  private var faviconPage: UInt64?
  private var faviconIdentity: FaviconImages.Identity?
  private var faviconRetryAt: TimeInterval?
  private var faviconError: String?
  var onFaviconRetry: ((UInt64) -> Void)?
  let closeButton = CloseButton()
  var onSelect: (() -> Void)?
  var onClose: (() -> Void)?
  var lastAttempt: TimeInterval?
  var lastError: String?

  init(entry: Entry) {
    self.entry = entry
    super.init(frame: .zero)
    wantsLayer = true
    layer?.cornerRadius = 10
    preview.imageScaling = .scaleProportionallyUpOrDown
    preview.wantsLayer = true
    preview.layer?.backgroundColor = NSColor.windowBackgroundColor.cgColor
    preview.layer?.cornerRadius = 6
    preview.layer?.masksToBounds = true
    iconBacking.wantsLayer = true
    iconBacking.layer?.backgroundColor = NSColor(calibratedWhite: 0.85, alpha: 0.12).cgColor
    iconBacking.layer?.cornerRadius = 8
    iconBacking.layer?.shadowColor = NSColor.black.cgColor
    iconBacking.layer?.shadowOpacity = 0.15
    iconBacking.layer?.shadowRadius = 2
    iconBacking.layer?.shadowOffset = CGSize(width: 0, height: -1)
    icon.image = NSRunningApplication(processIdentifier: entry.pid)?.icon
    appIcon = icon.image
    icon.imageScaling = .scaleProportionallyUpOrDown
    browserBadge.image = appIcon
    browserBadge.imageScaling = .scaleProportionallyUpOrDown
    browserBadge.isHidden = true
    closedSymbol.image = NSImage(
      systemSymbolName: "xmark.rectangle", accessibilityDescription: "Closed")
    closedSymbol.contentTintColor = .secondaryLabelColor
    stateBadge.contentTintColor = .labelColor
    stateBadge.imageScaling = .scaleProportionallyDown
    stateBadge.wantsLayer = true
    stateBadge.layer?.backgroundColor =
      NSColor.windowBackgroundColor.withAlphaComponent(0.9).cgColor
    stateBadge.layer?.cornerRadius = 4
    title.maximumNumberOfLines = 3
    title.font = .systemFont(ofSize: 12, weight: .medium)
    previewMessage.font = .systemFont(ofSize: 11, weight: .medium)
    previewMessage.textColor = .secondaryLabelColor
    previewMessage.alignment = .center
    previewMessage.maximumNumberOfLines = 3
    previewMessage.lineBreakMode = .byTruncatingTail
    previewMessage.wantsLayer = true
    previewMessage.layer?.backgroundColor =
      NSColor.windowBackgroundColor.withAlphaComponent(0.9).cgColor
    previewMessage.layer?.cornerRadius = 4
    addSubview(preview)
    addSubview(previewMessage)
    addSubview(closedSymbol)
    addSubview(stateBadge)
    addSubview(iconBacking)
    addSubview(icon)
    addSubview(browserBadge)
    addSubview(title)
    closeButton.image = NSImage(
      systemSymbolName: "xmark.circle.fill", accessibilityDescription: "Close")
    closeButton.contentTintColor = .systemRed
    closeButton.isBordered = false
    closeButton.target = self
    closeButton.action = #selector(closeClicked)
    closeButton.sendAction(on: .leftMouseDown)
    addSubview(closeButton)
    update(entry)
    clearPreview()
  }

  func update(_ entry: Entry) {
    precondition(self.entry.identity == entry.identity)
    if self.entry != entry {
      previewRevision &+= 1
      lastAttempt = nil
    }
    self.entry = entry
    closedSymbol.isHidden = !entry.closed
    let state =
      entry.windowID == nil
      ? nil
      : entry.minimized
        ? "Minimized"
        : entry.fullscreen == true ? "Full-screen" : nil
    stateBadge.isHidden = state == nil
    stateBadge.toolTip = state
    stateBadge.setAccessibilityLabel(state)
    stateBadge.image = state.flatMap {
      NSImage(
        systemSymbolName: entry.minimized
          ? "minus.rectangle" : "arrow.up.left.and.arrow.down.right",
        accessibilityDescription: $0)
    }
    title.stringValue = entry.windowID == nil ? entry.title : "\(entry.appName): \(entry.title)"
    title.toolTip = title.stringValue
    closeButton.toolTip = entry.windowID == nil ? "Quit \(entry.appName)" : "Close window"
    closeButton.setAccessibilityLabel(closeButton.toolTip)
    if entry.windowID == nil { clearPreview() }
    needsLayout = true
  }

  required init?(coder: NSCoder) { fatalError("WindowCard is created programmatically") }

  override func layout() {
    super.layout()
    preview.frame = NSRect(x: 10, y: 78, width: bounds.width - 32, height: bounds.height - 88)
    let messageHeight: CGFloat = previewMessage.stringValue.contains("\n") ? 44 : 20
    previewMessage.frame = NSRect(
      x: preview.frame.minX + 8,
      y: entry.closed ? preview.frame.midY - 20 : preview.frame.midY - messageHeight / 2,
      width: preview.frame.width - 16, height: messageHeight)
    closedSymbol.frame = NSRect(
      x: preview.frame.midX - 16, y: preview.frame.midY + 3, width: 32, height: 24)
    stateBadge.frame = NSRect(
      x: preview.frame.minX + 4, y: preview.frame.minY + 4, width: 24, height: 20)
    icon.frame = NSRect(
      x: preview.frame.maxX - Self.iconSide + 18, y: preview.frame.minY - 18,
      width: Self.iconSide, height: Self.iconSide)
    iconBacking.frame = icon.frame.insetBy(dx: 4, dy: 4)
    browserBadge.frame = NSRect(
      x: icon.frame.maxX - 19, y: icon.frame.minY - 1, width: 20, height: 20)
    if !browserBadge.isHidden, let size = icon.image?.size {
      let side = min(20, min(size.width, size.height) / 2)
      browserBadge.frame = NSRect(
        x: icon.frame.midX + size.width / 2 - side + 1,
        y: icon.frame.midY - size.height / 2 - 1, width: side, height: side)
    }
    title.frame = NSRect(x: 10, y: 10, width: bounds.width - 20, height: 48)
    closeButton.frame = NSRect(
      x: preview.frame.maxX - 24, y: preview.frame.maxY - 24, width: 24, height: 24)
  }

  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

  override func hitTest(_ point: NSPoint) -> NSView? {
    guard let hit = super.hitTest(point) else { return nil }
    return hit === closeButton || hit.isDescendant(of: closeButton) ? hit : self
  }

  override func mouseDown(with event: NSEvent) { onSelect?() }

  @objc private func closeClicked() { onClose?() }

  func clearFavicon() {
    faviconTask?.cancel()
    faviconTask = nil
    faviconPage = nil
    faviconIdentity = nil
    faviconRetryAt = nil
    faviconError = nil
    icon.image = appIcon
    icon.imageScaling = .scaleProportionallyUpOrDown
    icon.toolTip = nil
    browserBadge.isHidden = true
    needsLayout = true
  }

  func showFavicon(_ image: CGImage) {
    let scale = min(1, (Self.iconSide - 8) / CGFloat(max(image.width, image.height)))
    icon.image = NSImage(
      cgImage: image,
      size: NSSize(width: CGFloat(image.width) * scale, height: CGFloat(image.height) * scale))
    icon.imageScaling = .scaleProportionallyDown
    browserBadge.isHidden = false
    needsLayout = true
  }

  func favicon(
    _ result: Favicon, images: FaviconImages,
    now: TimeInterval = ProcessInfo.processInfo.systemUptime
  ) {
    if result.pageID == nil || faviconPage != result.pageID {
      clearFavicon()
    } else {
      faviconTask?.cancel()
    }
    guard let pageID = result.pageID else {
      icon.toolTip = result.status
      return
    }
    faviconPage = pageID
    faviconTask = Task { [weak self] in
      guard let identity = await images.identity(for: result),
        !Task.isCancelled, let self
      else { return }
      if faviconIdentity == identity {
        if let deadline = faviconRetryAt, now >= deadline {
          faviconRetryAt = now + 0.5
          onFaviconRetry?(pageID)
        }
        return
      }
      if browserBadge.isHidden { icon.toolTip = result.status }
      let previous = await images.previousImage(for: pageID)
      guard !Task.isCancelled else { return }
      if let previous, self.browserBadge.isHidden {
        self.showFavicon(previous)
      }
      guard result.data != nil else {
        faviconIdentity = identity
        faviconRetryAt = nil
        // Rust already schedules retries for cache misses.
        if !self.browserBadge.isHidden {
          self.icon.toolTip = "Previous favicon; \(result.status)"
        }
        return
      }
      do {
        let image = try await images.image(for: result)
        guard !Task.isCancelled else { return }
        faviconIdentity = identity
        faviconRetryAt = nil
        self.showFavicon(image)
        self.icon.toolTip = result.status
        self.faviconError = nil
      } catch is CancellationError {
      } catch {
        guard !Task.isCancelled else { return }
        faviconIdentity = identity
        self.faviconRetryAt = now + 0.5
        let detail = (error as? UiError)?.description ?? error.localizedDescription
        let status = "Favicon unavailable: \(detail); retrying"
        self.icon.toolTip =
          self.browserBadge.isHidden ? status : "Previous favicon; \(status)"
        if self.faviconError != status { log(status) }
        self.faviconError = status
        self.onFaviconRetry?(pageID)
      }
    }
  }

  func select(_ selected: Bool) {
    layer?.borderWidth = selected ? 3 : 0
    layer?.borderColor = NSColor.controlAccentColor.cgColor
    layer?.backgroundColor =
      (selected
      ? NSColor.selectedContentBackgroundColor.withAlphaComponent(0.22)
      : NSColor.controlBackgroundColor).cgColor
  }

  func status(_ message: String?, detail: String? = nil) {
    previewState = .active
    previewMessage.stringValue = [message, detail].compactMap { $0 }.joined(separator: "\n")
    previewMessage.toolTip = previewMessage.stringValue
    previewMessage.isHidden = message == nil
    needsLayout = true
  }

  func denyPreview() {
    guard previewState != .denied else { return }
    clearPreview()
    status("Permission required", detail: "Enable Screen Recording from the menu.")
    previewState = .denied
  }

  func retireOffscreenPreview() {
    if previewState != .idle { clearPreview() }
  }

  func clearPreview() {
    previewRevision &+= 1
    preview.image = nil
    lastAttempt = nil
    lastError = nil
    status(
      entry.closed
        ? "[Closed]" : entry.windowID == nil ? "[Application]" : "Waiting for preview...")
    previewState = .idle
  }
}

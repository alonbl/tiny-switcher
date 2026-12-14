import AppKit
import CoreGraphics
import CoreMedia
import Foundation
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import VideoToolbox

struct Entry: Decodable, Sendable, Equatable {
  let pid: Int32
  let windowID: UInt32?
  let title: String
  let appName: String
  let minimized: Bool
  let closed: Bool
  let fullscreen: Bool?

  enum CodingKeys: String, CodingKey {
    case pid, title, minimized, closed, fullscreen
    case windowID = "window_id"
    case appName = "app_name"
  }
}

struct Message: Decodable, Sendable {
  let command: String
  let mode: String?
  let selected: Int?
  let entries: [Entry]?
  let message: String?
  let inputMonitoringRequired: Bool?
  let sessionGeneration: UInt64?
  let icons: [Favicon]?
  let available: Bool?

  enum CodingKeys: String, CodingKey {
    case command, mode, selected, entries, message, icons, available
    case inputMonitoringRequired = "input_monitoring_required"
    case sessionGeneration = "generation"
  }

  func validate() throws {
    switch command {
    case "show":
      guard mode == "all_windows" || mode == "app_windows", let entries,
        let sessionGeneration, sessionGeneration > 0,
        let selected, entries.indices.contains(selected) || (entries.isEmpty && selected == 0),
        entries.allSatisfy({
          $0.pid > 0 && !$0.title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && (!$0.closed || $0.windowID == nil)
            && ($0.windowID != nil || (!$0.minimized && $0.fullscreen != true))
        })
      else { throw UiError("Invalid show message") }
    case "hide", "resetpreviews": break
    case "permissions":
      guard inputMonitoringRequired != nil else {
        throw UiError("Missing Input Monitoring requirement")
      }
    case "error", "notice":
      guard message != nil else { throw UiError("Missing error text") }
    case "favicons":
      guard let sessionGeneration, sessionGeneration > 0, let icons,
        icons.allSatisfy({ $0.pid > 0 && $0.windowID > 0 })
      else { throw UiError("Invalid favicon response") }
    case "faviconaccess":
      guard available != nil else { throw UiError("Missing favicon access result") }
    default: throw UiError("Unknown command: \(command)")
    }
  }
}

struct Favicon: Decodable, Sendable, Equatable {
  let pid: Int32
  let windowID: UInt32
  let path: String?
  let status: String

  enum CodingKeys: String, CodingKey {
    case pid, path, status
    case windowID = "window_id"
  }
}

actor FaviconImages {
  var images: [String: (CGImage, TimeInterval)] = [:]
  private static let maximumBytes = 256 * 1024

  func image(at path: String) throws -> CGImage {
    try Task.checkCancellation()
    let now = ProcessInfo.processInfo.systemUptime
    if let (image, time) = images[path], now - time < 30 { return image }
    let file = try FileHandle(forReadingFrom: URL(fileURLWithPath: path))
    defer {
      do { try file.close() } catch { log("Cannot close favicon file: \(error)") }
    }
    let data = try file.read(upToCount: Self.maximumBytes + 1) ?? Data()
    let image = try Self.decode(data)
    if images.count >= 128 { images.removeAll() }
    images[path] = (image, now)
    return image
  }

  static func decode(_ data: Data) throws -> CGImage {
    guard !data.isEmpty, data.count <= maximumBytes,
      let source = CGImageSourceCreateWithData(data as CFData, nil)
    else { throw UiError("Safari favicon is invalid or exceeds image limits") }
    let count = CGImageSourceGetCount(source)
    guard (1...64).contains(count) else {
      throw UiError("Safari favicon is invalid or exceeds image limits")
    }
    var bestIndex = 0
    var bestWidth = 0
    var bestHeight = 0
    for index in 0..<count {
      guard
        let properties = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any],
        let width = properties[kCGImagePropertyPixelWidth] as? Int,
        let height = properties[kCGImagePropertyPixelHeight] as? Int,
        width > 0, height > 0, width <= 4096, height <= 4096
      else { throw UiError("Safari favicon is invalid or exceeds image limits") }
      if width * height > bestWidth * bestHeight {
        bestIndex = index
        bestWidth = width
        bestHeight = height
      }
    }
    guard
      let image = CGImageSourceCreateThumbnailAtIndex(
        source, bestIndex,
        [
          kCGImageSourceCreateThumbnailFromImageAlways: true,
          kCGImageSourceThumbnailMaxPixelSize: min(128, max(bestWidth, bestHeight)),
          kCGImageSourceCreateThumbnailWithTransform: true,
        ] as CFDictionary)
    else { throw UiError("Safari favicon is invalid or exceeds image limits") }
    return image
  }

}

enum MouseCommand: String, Encodable {
  case select, close
}

struct MouseAction: Encodable {
  let command: MouseCommand
  let generation: UInt64
  let pid: Int32
  let windowID: UInt32?

  enum CodingKeys: String, CodingKey {
    case command, generation, pid
    case windowID = "window_id"
  }
}

struct UiError: Error, CustomStringConvertible {
  let description: String
  init(_ description: String) { self.description = description }
}

func log(_ text: String) {
  FileHandle.standardError.write(Data("tiny-switcher UI: \(text)\n".utf8))
}

final class OverlayPanel: NSPanel {
  override var canBecomeKey: Bool { false }
  override var canBecomeMain: Bool { false }
}

final class FlippedView: NSView {
  override var isFlipped: Bool { true }
}

@MainActor
protocol WindowCapturing: AnyObject {
  var allowed: Bool { get }
  func requestAccess() async throws
  func clear()
  func image(pid: Int32, id: UInt32, fullscreen: Bool?) async throws -> CGImage
}

@MainActor
final class CloseButton: NSButton {
  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}

@MainActor
final class WindowCard: NSView {
  static let iconSide: CGFloat = 48
  let entry: Entry
  let preview = NSImageView()
  let previewMessage = NSTextField(wrappingLabelWithString: "")
  let closedSymbol = NSImageView()
  let stateBadge = NSImageView()
  let title = NSTextField(wrappingLabelWithString: "")
  let iconBacking = NSView()
  let icon = NSImageView()
  let safariBadge = NSImageView()
  var appIcon: NSImage?
  private var faviconTask: Task<Void, Never>?
  private var faviconResult: Favicon?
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
    safariBadge.image = appIcon
    safariBadge.imageScaling = .scaleProportionallyUpOrDown
    safariBadge.isHidden = true
    closedSymbol.image = NSImage(
      systemSymbolName: "xmark.rectangle", accessibilityDescription: "Closed")
    closedSymbol.contentTintColor = .secondaryLabelColor
    closedSymbol.isHidden = !entry.closed
    stateBadge.isHidden = true
    if entry.windowID != nil,
      let state = entry.minimized ? "Minimized" : entry.fullscreen == true ? "Full-screen" : nil
    {
      stateBadge.image = NSImage(
        systemSymbolName: entry.minimized
          ? "minus.rectangle" : "arrow.up.left.and.arrow.down.right",
        accessibilityDescription: state)
      stateBadge.contentTintColor = .labelColor
      stateBadge.imageScaling = .scaleProportionallyDown
      stateBadge.toolTip = state
      stateBadge.setAccessibilityLabel(state)
      stateBadge.wantsLayer = true
      stateBadge.layer?.backgroundColor =
        NSColor.windowBackgroundColor.withAlphaComponent(0.9).cgColor
      stateBadge.layer?.cornerRadius = 4
      stateBadge.isHidden = false
    }
    title.stringValue = entry.windowID == nil ? entry.title : "\(entry.appName): \(entry.title)"
    title.maximumNumberOfLines = 3
    title.font = .systemFont(ofSize: 12, weight: .medium)
    title.toolTip = title.stringValue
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
    addSubview(safariBadge)
    addSubview(title)
    closeButton.image = NSImage(
      systemSymbolName: "xmark.circle.fill", accessibilityDescription: "Close")
    closeButton.contentTintColor = .systemRed
    closeButton.isBordered = false
    closeButton.toolTip = entry.windowID == nil ? "Quit \(entry.appName)" : "Close window"
    closeButton.setAccessibilityLabel(closeButton.toolTip)
    closeButton.target = self
    closeButton.action = #selector(closeClicked)
    closeButton.sendAction(on: .leftMouseDown)
    addSubview(closeButton)
    clearPreview()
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
    safariBadge.frame = NSRect(
      x: icon.frame.maxX - 19, y: icon.frame.minY - 1, width: 20, height: 20)
    if !safariBadge.isHidden, let size = icon.image?.size {
      let side = min(20, min(size.width, size.height) / 2)
      safariBadge.frame = NSRect(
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
    faviconResult = nil
    icon.image = appIcon
    icon.imageScaling = .scaleProportionallyUpOrDown
    icon.toolTip = nil
    safariBadge.isHidden = true
    needsLayout = true
  }

  func showFavicon(_ image: CGImage) {
    let scale = min(1, (Self.iconSide - 8) / CGFloat(max(image.width, image.height)))
    icon.image = NSImage(
      cgImage: image,
      size: NSSize(width: CGFloat(image.width) * scale, height: CGFloat(image.height) * scale))
    icon.imageScaling = .scaleProportionallyDown
    safariBadge.isHidden = false
    needsLayout = true
  }

  func favicon(_ result: Favicon, images: FaviconImages) {
    guard faviconResult != result else { return }
    clearFavicon()
    faviconResult = result
    icon.toolTip = result.status
    guard let path = result.path else { return }
    faviconTask = Task { [weak self] in
      do {
        let image = try await images.image(at: path)
        guard !Task.isCancelled, let self else { return }
        self.showFavicon(image)
      } catch is CancellationError {
      } catch {
        guard !Task.isCancelled, let self else { return }
        self.icon.toolTip = "Safari favicon unavailable: \(error.localizedDescription)"
        log("Safari favicon unavailable: \(error.localizedDescription)")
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
    previewMessage.stringValue = [message, detail].compactMap { $0 }.joined(separator: "\n")
    previewMessage.toolTip = previewMessage.stringValue
    previewMessage.isHidden = message == nil
    needsLayout = true
  }

  func clearPreview() {
    preview.image = nil
    lastAttempt = nil
    lastError = nil
    status(
      entry.closed
        ? "[Closed]" : entry.windowID == nil ? "[Application]" : "Waiting for preview...")
  }
}

@MainActor
final class Capture: WindowCapturing {
  private var windows: [SCWindow]?
  var generation: UInt64 = 0

  var allowed: Bool { CGPreflightScreenCaptureAccess() }

  func requestAccess() async throws {
    // Exercise the permission-gated API without capturing or retaining content.
    _ = try await SCShareableContent.excludingDesktopWindows(
      true, onScreenWindowsOnly: true)
  }

  func clear() {
    generation &+= 1
    windows = nil
  }

  func image(pid: Int32, id: UInt32, fullscreen: Bool?) async throws -> CGImage {
    guard CGPreflightScreenCaptureAccess() else {
      throw UiError("Screen Recording permission is required for window previews.")
    }
    if windows == nil {
      let token = generation
      let content = try await SCShareableContent.excludingDesktopWindows(
        true, onScreenWindowsOnly: false)
      guard generation == token else { throw CancellationError() }
      windows = content.windows
    }
    guard
      let window = windows?.first(where: {
        $0.windowID == id && $0.owningApplication?.processID == pid
      })
    else {
      windows = nil
      throw UiError("This window is not currently available to ScreenCaptureKit.")
    }
    let filter = SCContentFilter(desktopIndependentWindow: window)
    let size = window.frame.size
    guard size.width > 0, size.height > 0 else { throw UiError("Window has no drawable area.") }
    let scale = min(2, 512 / size.width, 320 / size.height)
    let width = max(1, Int(size.width * scale))
    let height = max(1, Int(size.height * scale))
    // The newer screenshot API fails with -3811 for inactive full-screen Spaces.
    if #available(macOS 26.0, *), fullscreen != true {
      let configuration = SCScreenshotConfiguration()
      configuration.width = width
      configuration.height = height
      configuration.showsCursor = false
      configuration.dynamicRange = .sdr
      let result = try await SCScreenshotManager.captureScreenshot(
        contentFilter: filter, configuration: configuration)
      guard let image = result.sdrImage else {
        throw UiError("ScreenCaptureKit returned no image.")
      }
      return image
    } else {
      let configuration = SCStreamConfiguration()
      configuration.width = width
      configuration.height = height
      configuration.showsCursor = false
      if fullscreen == true {
        let sample = try await SCScreenshotManager.captureSampleBuffer(
          contentFilter: filter, configuration: configuration)
        guard let pixels = CMSampleBufferGetImageBuffer(sample) else {
          throw UiError("ScreenCaptureKit returned no pixel buffer.")
        }
        var image: CGImage?
        let status = VTCreateCGImageFromCVPixelBuffer(pixels, options: nil, imageOut: &image)
        guard status == noErr, let image else {
          throw UiError("Cannot convert the captured pixel buffer: \(status).")
        }
        return image
      }
      return try await SCScreenshotManager.captureImage(
        contentFilter: filter, configuration: configuration)
    }
  }
}

@MainActor
protocol LoginItemManaging: AnyObject {
  var status: SMAppService.Status { get }
  func register() throws
  func unregister() throws
  func openSettings()
}

extension LoginItemManaging {
  func disable() throws {
    switch status {
    // mainApp reports notFound when no login-item record has ever existed.
    case .notRegistered, .notFound: return
    case .enabled, .requiresApproval: try unregister()
    @unknown default: throw UiError("macOS returned an unknown login-item state.")
    }
    guard status == .notRegistered || status == .notFound else {
      throw UiError("macOS has not disabled launch at login.")
    }
  }
}

@MainActor
final class LoginItem: LoginItemManaging {
  var status: SMAppService.Status { SMAppService.mainApp.status }
  func register() throws { try SMAppService.mainApp.register() }
  func unregister() throws { try SMAppService.mainApp.unregister() }
  func openSettings() { SMAppService.openSystemSettingsLoginItems() }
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
  var cards: [WindowCard] = []
  var selectedIndex = 0
  var mode = ""
  private var refreshTimer: Timer?
  private var readinessSent = false
  var sessionGeneration: UInt64 = 0
  private var renderedSessionGeneration: UInt64 = 0
  let actionOutput: (Data) throws -> Void
  private let faviconImages = FaviconImages()
  private var faviconResults: [Favicon] = []

  init(
    capture: any WindowCapturing,
    loginItem: any LoginItemManaging = LoginItem(),
    pasteboard: NSPasteboard = .general,
    openURL: @escaping (URL) -> Bool = { NSWorkspace.shared.open($0) },
    actionOutput: @escaping (Data) throws -> Void = {
      try FileHandle.standardOutput.write(contentsOf: $0)
    }
  ) {
    self.capture = capture
    self.loginItem = loginItem
    self.pasteboard = pasteboard
    self.openURL = openURL
    self.actionOutput = actionOutput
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
    status.button?.toolTip = "tiny-switcher"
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
      withTitle: "Accessibility settings...", action: #selector(openAccessibility),
      keyEquivalent: "")
    accessibility.target = self
    inputPermission.action = #selector(openInputMonitoring)
    inputPermission.target = self
    inputPermission.isHidden = true
    menu.addItem(inputPermission)
    let permission = menu.addItem(
      withTitle: "Enable window previews...", action: #selector(enablePreviews), keyEquivalent: "")
    permission.target = self
    let faviconPermission = menu.addItem(
      withTitle: "Safari favicons: Full Disk Access...", action: #selector(openFaviconAccess),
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
      FileHandle.standardOutput.write(Data("READY\n".utf8))
      readinessSent = true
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

  @objc private func openAccessibility() {
    FileHandle.standardOutput.write(Data("REQUEST_ACCESSIBILITY\n".utf8))
    openPrivacy("Privacy_Accessibility")
  }

  @objc private func openInputMonitoring() {
    FileHandle.standardOutput.write(Data("REQUEST_INPUT_MONITORING\n".utf8))
    openPrivacy("Privacy_ListenEvent")
  }

  @objc private func openFaviconAccess() {
    FileHandle.standardOutput.write(Data("REQUEST_FAVICON_ACCESS\n".utf8))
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
    FileHandle.standardOutput.write(Data("QUIT\n".utf8))
    NSApplication.shared.terminate(nil)
  }

  func receive(_ message: Message) throws {
    try message.validate()
    switch message.command {
    case "show":
      if let entries = message.entries, let selected = message.selected {
        sessionGeneration = message.sessionGeneration ?? 0
        show(mode: message.mode ?? "", entries: entries, selected: selected)
      }
    case "hide": hide()
    case "resetpreviews": resetPreviews()
    case "permissions":
      if let required = message.inputMonitoringRequired {
        inputPermission.isHidden = !required
      }
    case "error": showError(message.message ?? "Unknown core error")
    case "notice": showNotice(message.message ?? "Unknown action error")
    case "favicons":
      if visible, message.sessionGeneration == sessionGeneration, let icons = message.icons {
        faviconResults = icons
        applyFavicons()
      }
    case "faviconaccess":
      if message.available == true {
        showNotice("Safari favicon cache is readable.")
      } else {
        showNotice(
          "Cannot read Safari's favicon cache. Add tiny-switcher in Full Disk Access, enable it, then restart."
        )
        openPrivacy("Privacy_AllFiles")
      }
    default: break  // validate rejects unknown commands.
    }
  }

  private func applyFavicons() {
    for card in cards {
      if let result = faviconResults.first(where: {
        $0.pid == card.entry.pid && $0.windowID == card.entry.windowID
      }) {
        card.favicon(result, images: faviconImages)
      }
    }
  }

  private func sendMouseAction(_ command: MouseCommand, entry: Entry, generation: UInt64) {
    guard visible, generation == sessionGeneration, cards.contains(where: { $0.entry == entry })
    else { return }
    do {
      var data = try JSONEncoder().encode(
        MouseAction(
          command: command, generation: generation, pid: entry.pid, windowID: entry.windowID))
      data.append(10)
      try actionOutput(data)
    } catch {
      showNotice("Cannot send mouse action: \(error)")
    }
  }

  private func layoutPanel() {
    let screen =
      NSScreen.screens.first(where: { NSMouseInRect(NSEvent.mouseLocation, $0.frame, false) })
      ?? NSScreen.main
    let area = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1024, height: 768)
    let width = min(1440, area.width - 40)
    let height = min(720, area.height - 40)
    panel.setFrame(
      NSRect(x: area.midX - width / 2, y: area.midY - height / 2, width: width, height: height),
      display: false)
    scroll.frame = NSRect(x: 16, y: 16, width: width - 32, height: height - 32)
    panelMessage.frame = NSRect(x: 24, y: height / 2 - 30, width: width - 48, height: 60)
  }

  func render(mode: String, entries: [Entry], selected: Int) {
    if renderedSessionGeneration != sessionGeneration { faviconResults.removeAll() }
    layoutPanel()
    panelMessage.isHidden = true
    if cards.map(\.entry) != entries || self.mode != mode
      || renderedSessionGeneration != sessionGeneration
    {
      generation &+= 1
      pending.removeAll()
      capture.clear()
      for card in cards {
        card.clearFavicon()
        card.removeFromSuperview()
      }
      let token = sessionGeneration
      cards = entries.map { entry in
        let card = WindowCard(entry: entry)
        card.onSelect = { [weak self] in
          self?.sendMouseAction(.select, entry: entry, generation: token)
        }
        card.onClose = { [weak self] in
          self?.sendMouseAction(.close, entry: entry, generation: token)
        }
        return card
      }
      for card in cards { rows.addSubview(card) }
      applyFavicons()
    }
    renderedSessionGeneration = sessionGeneration
    self.mode = mode
    selectedIndex = selected
    let gap: CGFloat = 10
    let cardHeight: CGFloat = 180
    let width = scroll.contentSize.width
    let columns = max(1, Int((width + gap) / 200))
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
    rows.scrollToVisible(cards[selected].frame)
  }

  func show(mode: String, entries: [Entry], selected: Int) {
    clearNotice()
    render(mode: mode, entries: entries, selected: selected)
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
        card.clearPreview()
        continue
      }
      guard card.entry.windowID != nil else { continue }
      guard allowed else {
        card.clearPreview()
        card.status("Permission required", detail: "Enable Screen Recording from the menu.")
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
        inFlight = card
        defer { inFlight = nil }
        card.lastAttempt = ProcessInfo.processInfo.systemUptime
        if card.preview.image == nil && card.lastError == nil {
          card.status("Loading preview...")
        }
        do {
          let image = try await capture.image(
            pid: card.entry.pid, id: id, fullscreen: card.entry.fullscreen)
          guard visible, generation == token, scroll.documentVisibleRect.intersects(card.frame)
          else { continue }
          card.preview.image = NSImage(cgImage: image, size: .zero)
          card.lastError = nil
          card.status(nil)
        } catch {
          guard visible, generation == token, scroll.documentVisibleRect.intersects(card.frame)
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
    visible = false
    generation &+= 1
    pending.removeAll()
    refreshTimer?.invalidate()
    refreshTimer = nil
    for card in cards {
      card.clearPreview()
      card.clearFavicon()
    }
    faviconResults.removeAll()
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
    status.button?.toolTip = "tiny-switcher"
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
    status.button?.toolTip = "tiny-switcher: \(message)"
    log(message)
    if visible {
      panelMessage.stringValue = message
      panelMessage.toolTip = message
      panelMessage.isHidden = false
    }
  }

}

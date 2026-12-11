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
  private var images: [String: (CGImage, TimeInterval)] = [:]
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

  static func testRepresentations() throws {
    let data = NSMutableData()
    guard
      let destination = CGImageDestinationCreateWithData(data, "public.tiff" as CFString, 2, nil)
    else { throw UiError("Cannot create multi-resolution favicon fixture") }
    for side in [16, 64] {
      guard
        let context = CGContext(
          data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: side * 4,
          space: CGColorSpaceCreateDeviceRGB(),
          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
        let image = context.makeImage()
      else { throw UiError("Cannot create favicon representation") }
      CGImageDestinationAddImage(destination, image, nil)
    }
    guard CGImageDestinationFinalize(destination) else {
      throw UiError("Cannot encode multi-resolution favicon fixture")
    }
    let decoded = try decode(data as Data)
    guard decoded.width == 64, decoded.height == 64 else {
      throw UiError("Favicon decoder did not select the highest-resolution image")
    }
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
  private static let iconSide: CGFloat = 48
  let entry: Entry
  let preview = NSImageView()
  let previewMessage = NSTextField(wrappingLabelWithString: "")
  private let closedSymbol = NSImageView()
  private let stateBadge = NSImageView()
  private let title = NSTextField(wrappingLabelWithString: "")
  private let iconBacking = NSView()
  private let icon = NSImageView()
  private let safariBadge = NSImageView()
  private var appIcon: NSImage?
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

  private func showFavicon(_ image: CGImage) {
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

  func testFavicon(_ image: CGImage) throws {
    frame = NSRect(x: 0, y: 0, width: 200, height: 180)
    showFavicon(image)
    guard !safariBadge.isHidden, icon.image !== appIcon else {
      throw UiError("Favicon did not replace the icon with a Safari badge")
    }
    for crop in [
      CGRect(x: 0, y: 0, width: image.width, height: max(1, image.height / 2)),
      CGRect(x: 0, y: 0, width: max(1, image.width / 2), height: image.height),
    ] {
      guard let nonSquare = image.cropping(to: crop) else {
        throw UiError("Cannot create non-square favicon fixture")
      }
      showFavicon(nonSquare)
      layoutSubtreeIfNeeded()
      guard let size = icon.image?.size,
        abs(size.width / size.height - CGFloat(nonSquare.width) / CGFloat(nonSquare.height))
          < 0.001,
        max(size.width, size.height) < Self.iconSide,
        size.width <= CGFloat(nonSquare.width), size.height <= CGFloat(nonSquare.height),
        safariBadge.frame.width <= min(size.width, size.height) / 2,
        icon.imageScaling == .scaleProportionallyDown
      else { throw UiError("Favicon was stretched or lost its inset") }
    }
    favicon(
      Favicon(pid: entry.pid, windowID: 42, path: nil, status: "No cached favicon"),
      images: FaviconImages())
    guard safariBadge.isHidden, icon.image === appIcon, icon.toolTip == "No cached favicon",
      icon.imageScaling == .scaleProportionallyUpOrDown
    else {
      throw UiError("Missing favicon left a stale page icon")
    }
  }

  func testIconOverlayLayout() throws {
    guard preview.frame.intersects(iconBacking.frame), icon.frame.contains(iconBacking.frame),
      bounds.contains(safariBadge.frame), icon.frame.intersects(safariBadge.frame),
      icon.frame.midX > preview.frame.midX, icon.frame.minY < preview.frame.minY,
      bounds.contains(iconBacking.frame), icon.frame.maxX > preview.frame.maxX,
      iconBacking.frame.maxX > preview.frame.maxX, iconBacking.frame.minY < preview.frame.minY,
      abs((icon.frame.maxX - preview.frame.maxX) - (preview.frame.minY - icon.frame.minY)) < 0.001,
      title.frame.minX == preview.frame.minX, title.frame.width == bounds.width - 20,
      preview.frame.contains(closeButton.frame),
      preview.frame.contains(previewMessage.frame), !previewMessage.frame.intersects(title.frame),
      title.frame.maxY < min(iconBacking.frame.minY, safariBadge.frame.minY),
      subviews.first === preview
    else {
      throw UiError("Icon overlay obscures the title or does not straddle the bottom-right edge")
    }
    let iconPoint = convert(NSPoint(x: icon.frame.midX, y: icon.frame.midY), to: superview)
    guard hitTest(iconPoint) === self else {
      throw UiError("Overlaid icon does not select its window card")
    }
  }

  static func testWindowStates() throws {
    let states: [(Bool, Bool?, String?)] = [
      (false, nil, nil), (false, false, nil),
      (true, false, "Minimized"), (false, true, "Full-screen"), (true, true, "Minimized"),
    ]
    for (minimized, fullscreen, expected) in states {
      let entry = Entry(
        pid: getpid(), windowID: 42, title: "Fixture", appName: "Test",
        minimized: minimized, closed: false, fullscreen: fullscreen)
      let card = WindowCard(entry: entry)
      card.frame = NSRect(x: 0, y: 0, width: 200, height: 180)
      card.layoutSubtreeIfNeeded()
      guard card.stateBadge.isHidden == (expected == nil), card.stateBadge.toolTip == expected
      else {
        throw UiError("Window state badge does not reflect the reported state")
      }
      if expected != nil {
        guard card.stateBadge.image != nil, card.preview.frame.contains(card.stateBadge.frame),
          card.stateBadge.frame.maxX < card.preview.frame.midX,
          card.stateBadge.frame.maxY < card.preview.frame.midY,
          !card.stateBadge.frame.intersects(card.previewMessage.frame)
        else {
          throw UiError("Window state badge is not clearly placed at the preview's bottom-left")
        }
      }
    }
    let closed = WindowCard(
      entry: Entry(
        pid: getpid(), windowID: nil, title: "Closed", appName: "Test",
        minimized: false, closed: true, fullscreen: nil))
    guard !closed.closedSymbol.isHidden, closed.closedSymbol.image != nil,
      closed.previewMessage.stringValue == "[Closed]", closed.stateBadge.isHidden
    else { throw UiError("Windowless app did not display a neutral closed marker") }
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
  private var generation: UInt64 = 0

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
  private let panel: OverlayPanel
  private let scroll = NSScrollView()
  private let rows = FlippedView()
  private let panelMessage = NSTextField(wrappingLabelWithString: "")
  private let status: NSStatusItem
  private let notice = NSMenuItem(title: "", action: nil, keyEquivalent: "")
  private var noticeDismissalTask: Task<Void, Never>?
  private let inputPermission = NSMenuItem(
    title: "Input Monitoring settings...", action: nil, keyEquivalent: "")
  private let launchAtLogin = NSMenuItem(
    title: "Launch at Login", action: nil, keyEquivalent: "")
  private let loginSettings = NSMenuItem(
    title: "Login Items settings...", action: nil, keyEquivalent: "")
  private let versionDescription =
    "tiny-switcher \(BuildInfo.version) (build \(BuildInfo.build), \(BuildInfo.revision))"
  private let pasteboard: NSPasteboard
  private let loginItem: any LoginItemManaging
  private let capture: any WindowCapturing
  private var previewPermissionTask: Task<Void, Never>?
  private let openURL: (URL) -> Bool
  private var generation: UInt64 = 0
  private var pending: [WindowCard] = []
  private var inFlight: WindowCard?
  private var capturing = false
  private var visible = false
  private var cards: [WindowCard] = []
  private var selectedIndex = 0
  private var mode = ""
  private var refreshTimer: Timer?
  private var readinessSent = false
  private var sessionGeneration: UInt64 = 0
  private var renderedSessionGeneration: UInt64 = 0
  private let actionOutput: (Data) throws -> Void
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

  @objc private func toggleLaunchAtLogin() {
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

  @objc private func enablePreviews() {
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

  private func render(mode: String, entries: [Entry], selected: Int) {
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

  private func show(mode: String, entries: [Entry], selected: Int) {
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

  private func requestPreviews() {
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

  private func showError(_ message: String) {
    hide()
    showNotice(message)
  }

  private func showNotice(_ message: String) {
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

  func testProjectPage() throws {
    var opened: [URL] = []
    var succeeds = true
    let ui = SwitcherUI(
      capture: FixtureCapture(),
      openURL: { url in
        opened.append(url)
        return succeeds
      })
    guard let menu = ui.status.menu,
      let item = menu.item(withTitle: "Project on GitHub..."), item.isEnabled
    else { throw UiError("Project page is not available in the menu") }
    menu.performActionForItem(at: menu.index(of: item))
    guard opened.map(\.absoluteString) == ["https://github.com/alonbl/tiny-switcher"] else {
      throw UiError("Project menu action did not open the repository URL")
    }
    succeeds = false
    menu.performActionForItem(at: menu.index(of: item))
    guard ui.notice.toolTip == "Cannot open the GitHub project page." else {
      throw UiError("Project page failure was not reported")
    }
  }

  func testCopyVersionInformation() async throws {
    let pasteboard = NSPasteboard.withUniqueName()
    defer { pasteboard.releaseGlobally() }
    guard pasteboard.setString("<p>Previous clipboard contents</p>", forType: .html) else {
      throw UiError("Cannot prepare the version clipboard fixture")
    }
    let ui = SwitcherUI(capture: FixtureCapture(), pasteboard: pasteboard)
    guard let menu = ui.status.menu,
      let item = menu.item(withTitle: ui.versionDescription), item.isEnabled,
      item.image != nil, menu.item(withTitle: "Copy Version Information") == nil,
      ui.notice.isHidden
    else { throw UiError("Version row is not the copy action with an inline icon") }
    menu.performActionForItem(at: menu.index(of: item))
    guard pasteboard.string(forType: .string) == menu.items.first?.title,
      pasteboard.string(forType: .html) == nil,
      ui.notice.toolTip == "Version information copied.", !ui.notice.isHidden
    else { throw UiError("Menu action did not copy the displayed version as plain text") }
    guard let firstDismissal = ui.noticeDismissalTask else {
      throw UiError("Copy confirmation has no timeout")
    }
    menu.performActionForItem(at: menu.index(of: item))
    await firstDismissal.value
    guard !ui.notice.isHidden, let dismissal = ui.noticeDismissalTask else {
      throw UiError("An earlier copy timeout cleared a newer confirmation")
    }
    await dismissal.value
    guard ui.notice.isHidden, ui.notice.toolTip == nil,
      ui.status.button?.toolTip == "tiny-switcher",
      pasteboard.string(forType: .string) == ui.versionDescription
    else { throw UiError("Copy confirmation did not expire or cleared the copied text") }
    menu.performActionForItem(at: menu.index(of: item))
    guard let retiredDismissal = ui.noticeDismissalTask else {
      throw UiError("Repeated copy confirmation has no timeout")
    }
    ui.showNotice("Fixture permission notice")
    await retiredDismissal.value
    guard !ui.notice.isHidden, ui.notice.toolTip == "Fixture permission notice" else {
      throw UiError("Copy timeout cleared a newer permission notice")
    }
    ui.hide()
  }

  func testPermissionMenu() throws {
    guard inputPermission.isHidden else {
      throw UiError("Input Monitoring is shown before the core reports it is required")
    }
    for required in [false, true, false, true] {
      let data = Data(
        "{\"command\":\"permissions\",\"input_monitoring_required\":\(required)}".utf8)
      try receive(JSONDecoder().decode(Message.self, from: data))
      hide()
      guard inputPermission.isHidden == !required, !panel.isVisible else {
        throw UiError("Permission update did not preserve conditional menu visibility")
      }
    }
    let incomplete = try JSONDecoder().decode(
      Message.self, from: Data(#"{"command":"permissions"}"#.utf8))
    do {
      try receive(incomplete)
      throw UiError("Missing permission state accepted")
    } catch let error as UiError where error.description == "Missing Input Monitoring requirement" {
    }
  }

  func testLayout() throws {
    let entries = (0..<40).map {
      Entry(
        pid: getpid(), windowID: nil, title: "Window \($0) - Test", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    render(mode: "app_windows", entries: entries, selected: 39)
    guard scroll.documentVisibleRect.contains(cards[39].frame),
      rows.subviews.count == 40, !panel.canBecomeKey, panelMessage.isHidden,
      scroll.frame == panel.contentView?.bounds.insetBy(dx: 16, dy: 16)
    else {
      throw UiError("Selected row is not visible or panel steals keyboard focus")
    }
    panel.orderFrontRegardless()
    try cards[39].testIconOverlayLayout()
    showError("Fixture permission notice")
    guard !panel.isVisible, notice.toolTip == "Fixture permission notice" else {
      throw UiError("Permission/error notice left the switcher overlay visible")
    }
  }

  func testCapturedGrid(entries: [Entry]) async throws -> [CGImage] {
    show(mode: "all_windows", entries: entries, selected: 1)
    defer { hide() }
    let deadline = ProcessInfo.processInfo.systemUptime + 15
    while cards.contains(where: { $0.preview.image == nil }) {
      if let error = cards.compactMap(\.lastError).first { throw UiError(error) }
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Not every grid tile received a preview")
      }
      try await Task.sleep(for: .milliseconds(20))
    }
    return try cards.map {
      guard let image = $0.preview.image?.cgImage(forProposedRect: nil, context: nil, hints: nil)
      else { throw UiError("Tile has no capture image") }
      return image
    }
  }

  func testPreviewScheduling() async throws {
    @MainActor func waitUntil(_ condition: () -> Bool) async throws {
      let deadline = ProcessInfo.processInfo.systemUptime + 3
      while !condition() {
        guard ProcessInfo.processInfo.systemUptime < deadline else {
          throw UiError("Preview scheduler did not reach the expected state")
        }
        try await Task.sleep(for: .milliseconds(5))
      }
    }
    let fixture = FixtureCapture()
    let ui = SwitcherUI(capture: fixture)
    let entries = (1...3).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    let images = try await ui.testCapturedGrid(entries: entries)
    guard images.count == 3, Set(fixture.requests) == Set([1, 2, 3]), fixture.maximumActive == 1
    else {
      throw UiError("Unselected tiles were not captured serially")
    }
    fixture.paused = true
    ui.show(mode: "all_windows", entries: entries, selected: 0)
    try await waitUntil { ui.inFlight != nil }
    ui.show(mode: "all_windows", entries: entries, selected: 2)
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards.allSatisfy({ $0.preview.image != nil }) else {
      throw UiError("Changing selection discarded other tiles' captures")
    }
    let previousImages = ui.cards.map(\.preview.image)
    fixture.paused = true
    fixture.failIDs = [2]
    for card in ui.cards { card.lastAttempt = nil }
    ui.requestPreviews()
    try await waitUntil { ui.inFlight != nil }
    guard
      zip(ui.cards, previousImages).allSatisfy({
        $0.preview.image === $1 && $0.previewMessage.isHidden
      })
    else {
      throw UiError("Refreshing disturbed an existing preview")
    }
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards[1].preview.image === previousImages[1],
      ui.cards[1].previewMessage.stringValue == "Previous capture\nFixture capture unavailable"
    else {
      throw UiError("A refresh failure discarded the previous image or hid its error")
    }
    fixture.paused = true
    fixture.failIDs = []
    for card in ui.cards { card.lastAttempt = nil }
    ui.selectedIndex = 1
    ui.requestPreviews()
    try await waitUntil { ui.inFlight != nil }
    guard ui.cards[1].preview.image === previousImages[1],
      ui.cards[1].previewMessage.stringValue == "Previous capture\nFixture capture unavailable"
    else {
      throw UiError("Retrying a failed refresh toggled its existing preview message")
    }
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards.allSatisfy({ $0.previewMessage.isHidden && $0.lastError == nil }) else {
      throw UiError("Successful refresh retained an obsolete error")
    }
    ui.hide()
    fixture.paused = true
    ui.show(mode: "all_windows", entries: entries, selected: 1)
    try await waitUntil { ui.inFlight != nil }
    ui.hide()
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards.allSatisfy({ $0.preview.image == nil }), ui.pending.isEmpty, !ui.capturing else {
      throw UiError("A retired capture repopulated the hidden grid")
    }
    fixture.failIDs = [2]
    ui.show(mode: "all_windows", entries: entries, selected: 1)
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image != nil, ui.cards[2].preview.image != nil,
      ui.cards[1].preview.image == nil, ui.cards[1].lastError != nil
    else {
      throw UiError("One failed capture blocked or misrepresented other tiles")
    }
    ui.hide()

    let closed = Entry(
      pid: getpid(), windowID: nil, title: "Closed app", appName: "Test",
      minimized: false, closed: true, fullscreen: nil)
    let unresolved = Entry(
      pid: getpid(), windowID: nil, title: "Unresolved app", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    fixture.failIDs = [1]
    let requestCount = fixture.requests.count
    ui.show(mode: "all_windows", entries: [closed, unresolved, entries[0]], selected: 0)
    try await waitUntil { !ui.capturing }
    for card in ui.cards { card.layoutSubtreeIfNeeded() }
    guard ui.cards[0].previewMessage.stringValue == "[Closed]",
      ui.cards[1].previewMessage.stringValue == "[Application]",
      ui.cards[2].previewMessage.stringValue == "Preview unavailable\nFixture capture unavailable",
      ui.cards[2].previewMessage.toolTip?.contains("Fixture capture unavailable") == true,
      ui.cards.allSatisfy({ $0.preview.frame.contains($0.previewMessage.frame) }),
      Array(fixture.requests.dropFirst(requestCount)) == [1]
    else {
      throw UiError(
        "Closed, unresolved and failed previews were not distinguished inside the preview")
    }
    fixture.failIDs = []
    ui.show(mode: "all_windows", entries: [entries[0], unresolved], selected: 0)
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image != nil, ui.cards[0].previewMessage.isHidden else {
      throw UiError("Reopened window retained its closed marker")
    }
    let reset = try JSONDecoder().decode(
      Message.self, from: Data(#"{"command":"resetpreviews"}"#.utf8))
    let previousImage = ui.cards[0].preview.image
    let previousGeneration = ui.generation
    let previousSession = ui.sessionGeneration
    let previousClears = fixture.clears
    fixture.paused = true
    try ui.receive(reset)
    try await waitUntil { ui.inFlight != nil }
    try ui.receive(reset)
    guard ui.visible, ui.sessionGeneration == previousSession,
      ui.generation != previousGeneration, fixture.clears == previousClears + 2,
      ui.cards[0].preview.image === previousImage
    else {
      throw UiError("Workspace recovery failed to retire capture state or disturbed the overlay")
    }
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image === previousImage else {
      throw UiError("A pre-recovery capture replaced a valid preview")
    }
    ui.requestPreviews()
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image != nil, ui.cards[0].preview.image !== previousImage,
      fixture.maximumActive == 1
    else {
      throw UiError("Workspace recovery did not refresh previews serially")
    }
    ui.hide()
  }

  func testPreviewPermissionRequest() async throws {
    let fixture = FixtureCapture()
    fixture.allowed = false
    var settings: [URL] = []
    var openedBeforeRequestCompleted = false
    let ui = SwitcherUI(
      capture: fixture,
      openURL: { url in
        openedBeforeRequestCompleted =
          openedBeforeRequestCompleted || !fixture.accessRequestCompleted
        settings.append(url)
        return true
      })
    ui.enablePreviews()
    ui.enablePreviews()
    await ui.previewPermissionTask?.value
    guard fixture.accessRequests == 1, settings.count == 1,
      settings[0].query == "Privacy_ScreenCapture", !openedBeforeRequestCompleted,
      ui.notice.toolTip?.contains("then restart") == true
    else { throw UiError("Preview settings opened before a single completed access request") }

    fixture.accessRequestFails = true
    ui.enablePreviews()
    await ui.previewPermissionTask?.value
    guard settings.count == 2, !openedBeforeRequestCompleted,
      ui.notice.toolTip?.contains("Fixture Screen Recording denied") == true
    else { throw UiError("Denied preview access was hidden or prevented opening settings") }

    fixture.accessRequestFails = false
    fixture.allowed = true
    ui.enablePreviews()
    await ui.previewPermissionTask?.value
    guard settings.count == 3, fixture.requests.isEmpty,
      ui.notice.toolTip == "Screen Recording access is available."
    else { throw UiError("Preview permission setup captured content or misreported access") }
  }

  func testLoginItem() throws {
    let fixture = FixtureLoginItem()
    try fixture.disable()
    let ui = SwitcherUI(capture: FixtureCapture(), loginItem: fixture)
    guard fixture.registrations == 0, fixture.removals == 0,
      ui.launchAtLogin.state == .off, ui.loginSettings.isHidden
    else { throw UiError("Launch at login was changed without opting in") }
    ui.toggleLaunchAtLogin()
    guard fixture.registrations == 1, ui.launchAtLogin.state == .on,
      ui.loginSettings.isHidden
    else {
      throw UiError("Opting in did not enable launch at login")
    }
    fixture.fail = true
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .on,
      ui.notice.toolTip?.contains("Fixture login-item error") == true
    else { throw UiError("Failed unregistration was presented as success") }
    fixture.fail = false
    ui.toggleLaunchAtLogin()
    guard fixture.removals == 1, ui.launchAtLogin.state == .off else {
      throw UiError("Opting out did not disable launch at login")
    }
    fixture.registrationStatus = .requiresApproval
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .mixed, fixture.settingsOpened == 1,
      !ui.loginSettings.isHidden
    else {
      throw UiError("Pending approval was presented as enabled")
    }
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .off, fixture.removals == 2,
      ui.loginSettings.isHidden
    else {
      throw UiError("Pending login registration could not be disabled")
    }
    fixture.fail = true
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .off,
      ui.notice.toolTip?.contains("Fixture login-item error") == true
    else { throw UiError("Failed registration was presented as success") }
    fixture.status = .requiresApproval
    ui.menuWillOpen(NSMenu())
    guard ui.launchAtLogin.state == .mixed, !ui.loginSettings.isHidden else {
      throw UiError("Menu did not expose settings for external pending approval")
    }
    fixture.status = .enabled
    ui.menuWillOpen(NSMenu())
    guard ui.launchAtLogin.state == .on, ui.loginSettings.isHidden else {
      throw UiError("Menu did not reflect an external login-item change")
    }
    fixture.status = .notFound
    ui.menuWillOpen(NSMenu())
    guard ui.launchAtLogin.isEnabled, ui.launchAtLogin.state == .off,
      ui.loginSettings.isHidden
    else {
      throw UiError("Missing login-item registration prevented opting in")
    }
    fixture.fail = false
    fixture.registrationStatus = .enabled
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .on else {
      throw UiError("First login-item registration failed")
    }
    fixture.status = .notFound
    fixture.fail = true
    try fixture.disable()
    guard fixture.removals == 2 else {
      throw UiError("Cleanup tried to unregister a nonexistent login item")
    }
    fixture.status = .enabled
    fixture.fail = false
    fixture.refuseRemoval = true
    do {
      try fixture.disable()
      throw UiError("Unconfirmed login-item removal was accepted")
    } catch let error as UiError
      where error.description == "macOS has not disabled launch at login."
    {}
  }

  func testMouseActions() throws {
    var output: [Data] = []
    let ui = SwitcherUI(capture: FixtureCapture(), actionOutput: { output.append($0) })
    let entry = Entry(
      pid: getpid(), windowID: 42, title: "Fixture", appName: "Test", minimized: false,
      closed: false, fullscreen: nil)
    ui.sessionGeneration = 1
    ui.show(mode: "all_windows", entries: [entry], selected: 0)
    defer { ui.hide() }
    let card = ui.cards[0]
    let buttonPoint = card.convert(
      NSPoint(x: card.closeButton.frame.midX, y: card.closeButton.frame.midY), to: card.superview)
    guard card.hitTest(buttonPoint) === card.closeButton, !ui.panel.ignoresMouseEvents else {
      throw UiError("Close button is not independently clickable")
    }
    card.closeButton.performClick(nil)
    guard output.count == 1, ui.panel.isVisible, ui.cards.count == 1 else {
      throw UiError("Closing a tile selected it or optimistically removed it")
    }
    let close = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any]
    guard close?["command"] as? String == "close", close?["window_id"] as? Int == 42,
      close?["generation"] as? Int == 1, output[0].last == 10
    else { throw UiError("Close action lost its identity or JSON line framing") }
    let previewPoint = card.convert(
      NSPoint(x: card.preview.frame.midX, y: card.preview.frame.midY), to: card.superview)
    guard let body = card.hitTest(previewPoint), body === card,
      let click = NSEvent.mouseEvent(
        with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0,
        windowNumber: ui.panel.windowNumber, context: nil, eventNumber: 1, clickCount: 1,
        pressure: 1)
    else { throw UiError("Preview body is not clickable") }
    body.mouseDown(with: click)
    guard output.count == 2 else { throw UiError("Preview click did not send exactly one action") }
    let select = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any]
    guard select?["command"] as? String == "select" else {
      throw UiError("Preview click did not select its target")
    }
    ui.hide()
    ui.sessionGeneration = 2
    ui.show(mode: "all_windows", entries: [entry], selected: 0)
    card.closeButton.performClick(nil)
    guard output.count == 2 else { throw UiError("Retired tile sent an action into a new session") }
    ui.show(mode: "app_windows", entries: [], selected: 0)
    ui.showNotice("Fixture close refused")
    guard ui.panel.isVisible, ui.cards.isEmpty,
      ui.panelMessage.stringValue == "Fixture close refused", !ui.panelMessage.isHidden
    else { throw UiError("Empty grid or action error dismissed the switcher") }
  }
}

@MainActor
final class FixtureLoginItem: LoginItemManaging {
  var status: SMAppService.Status = .notRegistered
  var registrationStatus: SMAppService.Status = .enabled
  var registrations = 0
  var removals = 0
  var settingsOpened = 0
  var fail = false
  var refuseRemoval = false

  func register() throws {
    if fail { throw UiError("Fixture login-item error") }
    registrations += 1
    status = registrationStatus
  }

  func unregister() throws {
    if fail { throw UiError("Fixture login-item error") }
    removals += 1
    if !refuseRemoval { status = .notRegistered }
  }

  func openSettings() { settingsOpened += 1 }
}

@MainActor
final class FixtureCapture: WindowCapturing {
  var allowed = true
  var accessRequests = 0
  var accessRequestCompleted = false
  var accessRequestFails = false
  var requests: [UInt32] = []
  var maximumActive = 0
  var clears = 0
  var paused = false
  var failIDs: Set<UInt32> = []
  private var active = 0
  func requestAccess() async throws {
    accessRequests += 1
    accessRequestCompleted = false
    try await Task.sleep(for: .milliseconds(20))
    accessRequestCompleted = true
    if accessRequestFails { throw UiError("Fixture Screen Recording denied") }
  }
  func clear() { clears += 1 }
  func image(pid: Int32, id: UInt32, fullscreen: Bool?) async throws -> CGImage {
    requests.append(id)
    active += 1
    maximumActive = max(maximumActive, active)
    defer { active -= 1 }
    while paused { try await Task.sleep(for: .milliseconds(5)) }
    try await Task.sleep(for: .milliseconds(20))
    if failIDs.contains(id) { throw UiError("Fixture capture unavailable") }
    guard
      let context = CGContext(
        data: nil, width: 2, height: 2, bitsPerComponent: 8, bytesPerRow: 8,
        space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
    else { throw UiError("Cannot create fixture image") }
    context.setFillColor(NSColor.green.cgColor)
    context.fill(CGRect(x: 0, y: 0, width: 2, height: 2))
    guard let image = context.makeImage() else { throw UiError("Cannot render fixture image") }
    return image
  }
}

@main
struct TinySwitcherUI {
  @MainActor static func main() {
    if CommandLine.arguments.dropFirst().first == "--unregister-login-item" {
      do {
        guard CommandLine.arguments.count == 2,
          Bundle.main.bundleIdentifier == "local.tiny-switcher"
        else { throw UiError("Login-item cleanup requires the signed app bundle.") }
        try LoginItem().disable()
        print("LOGIN_ITEM_UNREGISTERED")
        return
      } catch {
        log("Cannot unregister launch at login: \(error)")
        exit(1)
      }
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let ui = SwitcherUI(capture: Capture())
    app.delegate = ui
    if CommandLine.arguments.contains("--self-test") {
      Task { @MainActor in
        do {
          let data = Data(
            #"{"command":"show","generation":1,"mode":"all_windows","selected":0,"entries":[{"pid":1,"window_id":12,"title":"日本語\nTabbed\twindow","app_name":"Test","minimized":false,"closed":false}]}"#
              .utf8)
          let message = try JSONDecoder().decode(Message.self, from: data)
          try message.validate()
          guard message.entries?.first?.title == "日本語\nTabbed\twindow" else {
            throw UiError("UTF-8/JSON round trip failed")
          }
          let invalid = Message(
            command: "show", mode: "all_windows", selected: 3, entries: message.entries,
            message: nil,
            inputMonitoringRequired: nil, sessionGeneration: 1, icons: nil, available: nil)
          do {
            try invalid.validate()
            throw UiError("Out-of-range selection accepted")
          } catch let error as UiError where error.description == "Invalid show message" {}
          try await ui.testCopyVersionInformation()
          try ui.testProjectPage()
          try ui.testPermissionMenu()
          try await ui.testPreviewPermissionRequest()
          try ui.testLoginItem()
          try WindowCard.testWindowStates()
          try ui.testLayout()
          try ui.testMouseActions()
          let image = try await FixtureCapture().image(pid: getpid(), id: 1, fullscreen: nil)
          guard
            let imageData = NSBitmapImageRep(cgImage: image).representation(
              using: .png, properties: [:]),
            let entry = message.entries?.first
          else { throw UiError("Cannot construct favicon fixture") }
          let favicon = try FaviconImages.decode(imageData)
          guard favicon.width == image.width, favicon.height == image.height else {
            throw UiError("Favicon decoder enlarged a tiny bitmap")
          }
          try FaviconImages.testRepresentations()
          let faviconCard = WindowCard(entry: entry)
          try faviconCard.testFavicon(favicon)
          withExtendedLifetime(faviconCard) {}
          do {
            _ = try FaviconImages.decode(Data(repeating: 0, count: 256 * 1024 + 1))
            throw UiError("Oversized favicon accepted")
          } catch let error as UiError
            where error.description == "Safari favicon is invalid or exceeds image limits"
          {}
          try await ui.testPreviewScheduling()
          print(
            "Swift protocol, permission menu, thumbnail scheduling and 40-tile layout checks passed"
          )
          app.terminate(nil)
        } catch {
          log("\(error)")
          exit(1)
        }
      }
      app.run()
      return
    }
    if CommandLine.arguments.contains("--capture-test") {
      Task { @MainActor in
        do {
          let fixtures = [NSColor.green, .red, .blue].enumerated().map { index, color in
            let window = NSWindow(
              contentRect: NSRect(x: 80 + index * 40, y: 80, width: 320, height: 240),
              styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
            window.title = "tiny-switcher capture fixture \(index)"
            window.isReleasedWhenClosed = false
            window.backgroundColor = color
            window.orderFrontRegardless()
            return window
          }
          defer { for window in fixtures { window.close() } }
          try await Task.sleep(for: .milliseconds(500))
          for fullScreenScenario in [false, true] {
            log(
              "Capture fixture: \(fullScreenScenario ? "full-screen Spaces" : "ordinary windows")")
            if fullScreenScenario {
              app.setActivationPolicy(.regular)
              app.activate()
              for window in fixtures.prefix(2) {
                window.collectionBehavior = [.fullScreenPrimary]
                window.makeKeyAndOrderFront(nil)
                window.toggleFullScreen(nil)
                let deadline = ProcessInfo.processInfo.systemUptime + 15
                while !window.styleMask.contains(.fullScreen) || !window.isOnActiveSpace {
                  guard ProcessInfo.processInfo.systemUptime < deadline else {
                    throw UiError("Fixture did not enter its full-screen Space")
                  }
                  try await Task.sleep(for: .milliseconds(100))
                }
                try await Task.sleep(for: .seconds(1))
              }
              guard !fixtures[0].isOnActiveSpace, fixtures[1].isOnActiveSpace else {
                throw UiError("Fixture did not leave the first full-screen Space inactive")
              }
            }
            let entries = fixtures.map {
              Entry(
                pid: getpid(), windowID: UInt32($0.windowNumber), title: $0.title,
                appName: "tiny-switcher", minimized: false, closed: false,
                fullscreen: $0.styleMask.contains(.fullScreen))
            }
            let images = try await ui.testCapturedGrid(entries: entries)
            if fullScreenScenario
              && (fixtures[0].isOnActiveSpace || !fixtures[1].isOnActiveSpace)
            {
              throw UiError("Capturing an inactive full-screen window changed the active Space")
            }
            for (index, image) in images.enumerated() {
              guard image.width > 100, image.height > 100 else {
                throw UiError("Fixture capture is empty")
              }
              var pixel = [UInt8](repeating: 0, count: 4)
              let colorSpace = CGColorSpaceCreateDeviceRGB()
              let valid = pixel.withUnsafeMutableBytes { bytes -> Bool in
                guard
                  let context = CGContext(
                    data: bytes.baseAddress, width: 1, height: 1, bitsPerComponent: 8,
                    bytesPerRow: 4, space: colorSpace,
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
                else { return false }
                context.draw(image, in: CGRect(x: 0, y: 0, width: 1, height: 1))
                return true
              }
              let dominant = [1, 0, 2][index]
              guard valid,
                (0..<3).filter({ $0 != dominant }).allSatisfy({
                  Int(pixel[dominant]) > Int(pixel[$0]) + 50
                })
              else {
                throw UiError("Fixture pixels do not match test window \(index)")
              }
            }
          }
          print(
            "Own-window ScreenCaptureKit fixture passed (three thumbnail tiles; active and inactive full-screen Spaces)"
          )
          app.terminate(nil)
        } catch {
          log("Capture fixture: \(error)")
          exit(1)
        }
      }
    } else {
      // readLine buffers bytes across pipe reads, including split UTF-8 code points.
      DispatchQueue.global(qos: .userInitiated).async {
        while let line = readLine() {
          do {
            let message = try JSONDecoder().decode(Message.self, from: Data(line.utf8))
            try message.validate()
            DispatchQueue.main.async {
              do { try ui.receive(message) } catch {
                log("\(error)")
                exit(1)
              }
            }
          } catch {
            log("Invalid IPC: \(error)")
            DispatchQueue.main.async { exit(1) }
            return
          }
        }
        DispatchQueue.main.async { app.terminate(nil) }
      }
    }
    app.run()
    withExtendedLifetime(ui) {}
  }
}

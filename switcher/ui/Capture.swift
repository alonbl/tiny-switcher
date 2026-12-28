import CoreGraphics
import CoreMedia
import Foundation
import ScreenCaptureKit
import VideoToolbox

@MainActor
protocol WindowCapturing: AnyObject {
  var allowed: Bool { get }
  func requestAccess() async throws
  func clear()
  func image(pid: Int32, id: UInt32, fullscreen: Bool?, metrics: OverlayMetrics?) async throws
    -> CGImage
}

// A shareable-content snapshot can serve a batch of distinct windows, but
// must not supply the same cached frame for that window's next refresh.
struct CaptureInventory<Window> {
  private var windows: [Entry.Identity: Window] = [:]
  private var consumed: Set<Entry.Identity> = []
  private var retryMissingAt: TimeInterval = 0
  private var expiresAt: TimeInterval = 0

  mutating func replace(_ windows: [Entry.Identity: Window], now: TimeInterval) {
    self.windows = windows
    consumed.removeAll(keepingCapacity: true)
    retryMissingAt = now + 0.25
    expiresAt = now + 3
  }

  func recentlyMissing(_ identity: Entry.Identity, now: TimeInterval) -> Bool {
    now < retryMissingAt && windows[identity] == nil && !consumed.contains(identity)
  }

  mutating func take(_ identity: Entry.Identity, now: TimeInterval) -> Window? {
    guard now < expiresAt, let window = windows.removeValue(forKey: identity) else { return nil }
    consumed.insert(identity)
    return window
  }
}

struct CaptureDimensions {
  let width: Int
  let height: Int

  init(size: CGSize) throws {
    guard size.width.isFinite, size.height.isFinite, size.width > 0, size.height > 0 else {
      throw UiError("Window has no drawable area.")
    }
    let scale = min(2, 512 / size.width, 320 / size.height)
    width = max(1, Int(size.width * scale))
    height = max(1, Int(size.height * scale))
  }
}

@MainActor
final class Capture: WindowCapturing {
  private var inventory = CaptureInventory<SCWindow>()
  var generation: UInt64 = 0

  var allowed: Bool { CGPreflightScreenCaptureAccess() }

  func requestAccess() async throws {
    // Exercise the permission-gated API without capturing or retaining content.
    _ = try await SCShareableContent.excludingDesktopWindows(
      true, onScreenWindowsOnly: true)
  }

  func clear() {
    generation &+= 1
    inventory = CaptureInventory()
  }

  private func window(for identity: Entry.Identity, metrics: OverlayMetrics?) async throws
    -> SCWindow
  {
    let start = ProcessInfo.processInfo.systemUptime
    if let window = inventory.take(identity, now: start) {
      return window
    }
    let unavailable = UiError("This window is not currently available to ScreenCaptureKit.")
    guard !inventory.recentlyMissing(identity, now: start) else { throw unavailable }
    let token = generation
    metrics?.inventoryReloads += 1
    let content = try await SCShareableContent.excludingDesktopWindows(
      true, onScreenWindowsOnly: false)
    guard generation == token else { throw CancellationError() }
    var windows: [Entry.Identity: SCWindow] = [:]
    for window in content.windows {
      guard let owner = window.owningApplication else { continue }
      windows[Entry.Identity(pid: owner.processID, windowID: window.windowID)] = window
    }
    let now = ProcessInfo.processInfo.systemUptime
    inventory.replace(windows, now: now)
    guard let window = inventory.take(identity, now: now) else { throw unavailable }
    return window
  }

  func image(pid: Int32, id: UInt32, fullscreen: Bool?, metrics: OverlayMetrics?) async throws
    -> CGImage
  {
    guard CGPreflightScreenCaptureAccess() else {
      throw UiError("Screen Recording permission is required for window previews.")
    }
    let window = try await window(for: Entry.Identity(pid: pid, windowID: id), metrics: metrics)
    let filter = SCContentFilter(desktopIndependentWindow: window)
    let dimensions = try CaptureDimensions(size: window.frame.size)
    // The newer screenshot API fails with -3811 for inactive full-screen Spaces.
    if #available(macOS 26.0, *), fullscreen != true {
      let configuration = SCScreenshotConfiguration()
      configuration.width = dimensions.width
      configuration.height = dimensions.height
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
      configuration.width = dimensions.width
      configuration.height = dimensions.height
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

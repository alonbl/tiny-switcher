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
  func image(pid: Int32, id: UInt32, fullscreen: Bool?) async throws -> CGImage
}

@MainActor
final class Capture: WindowCapturing {
  private var windows: [Entry.Identity: SCWindow]?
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
      var inventory: [Entry.Identity: SCWindow] = [:]
      for window in content.windows {
        guard let owner = window.owningApplication else { continue }
        inventory[Entry.Identity(pid: owner.processID, windowID: window.windowID)] = window
      }
      windows = inventory
    }
    guard let window = windows?[Entry.Identity(pid: pid, windowID: id)] else {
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

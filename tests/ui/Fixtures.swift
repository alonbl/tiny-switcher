import AppKit
import CoreGraphics
import CoreMedia
import Foundation
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import VideoToolbox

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
  var pauseOnNextRequest = false
  var denyNextRequest = false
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
  func image(pid: Int32, id: UInt32, fullscreen: Bool?, metrics: OverlayMetrics? = nil) async throws
    -> CGImage
  {
    requests.append(id)
    if pauseOnNextRequest {
      paused = true
      pauseOnNextRequest = false
    }
    active += 1
    maximumActive = max(maximumActive, active)
    defer { active -= 1 }
    while paused { try await Task.sleep(for: .milliseconds(5)) }
    try await Task.sleep(for: .milliseconds(20))
    if denyNextRequest {
      denyNextRequest = false
      throw PreviewPermissionDenied()
    }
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

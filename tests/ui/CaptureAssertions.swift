import AppKit
import CoreGraphics
import CoreMedia
import Foundation
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import VideoToolbox

extension SwitcherUI {
  func testCapturedGrid(entries: [Entry]) async throws -> [CGImage] {
    show(mode: .allWindows, entries: entries, selected: 1)
    defer { hide() }
    let deadline = ProcessInfo.processInfo.systemUptime + 15
    while cards.contains(where: { $0.preview.image == nil }) {
      guard capture.allowed else {
        throw UiError(
          "Screen Recording permission is required for the tiny-switcher capture-test app; its grant is separate from the installed app."
        )
      }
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
}

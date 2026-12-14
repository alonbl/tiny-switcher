import AppKit
import CoreGraphics
import CoreMedia
import Foundation
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import VideoToolbox

@main
struct CaptureMain {
  @MainActor static func main() {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let ui = SwitcherUI(capture: Capture())
    app.delegate = ui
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
    app.run()
    withExtendedLifetime(ui) {}
  }
}

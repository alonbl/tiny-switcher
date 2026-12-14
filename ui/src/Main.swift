import AppKit
import CoreGraphics
import CoreMedia
import Foundation
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import VideoToolbox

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
    guard CommandLine.arguments.count == 1 else {
      log("Expected no arguments or --unregister-login-item")
      exit(1)
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let ui = SwitcherUI(capture: Capture())
    app.delegate = ui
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
    app.run()
    withExtendedLifetime(ui) {}
  }
}

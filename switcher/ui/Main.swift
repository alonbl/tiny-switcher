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
    signal(SIGPIPE, SIG_IGN)
    if CommandLine.arguments.dropFirst().first == "--unregister-login-item" {
      do {
        guard CommandLine.arguments.count == 2,
          Bundle.main.bundleIdentifier == "local.tiny-switcher"
        else { throw UiError("Login-item cleanup requires the signed app bundle.") }
        try LoginItem().disable()
        try FileHandle.standardOutput.write(contentsOf: UiResponse.loginItemUnregistered.encoded())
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
    DispatchQueue.global(qos: .userInitiated).async {
      var reader = IPCReader(descriptor: STDIN_FILENO)
      reader.deliver { result in
        switch result {
        case .success(.some(let message)):
          do { try ui.receive(message) } catch {
            log("\(error)")
            exit(1)
          }
        case .success(.none):
          app.terminate(nil)
        case .failure(let error):
          log("Invalid IPC: \(error)")
          exit(1)
        }
      }
    }
    app.run()
    withExtendedLifetime(ui) {}
  }
}

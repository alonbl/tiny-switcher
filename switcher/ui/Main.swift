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
    // tiny-switcher: incremental-check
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
    if let descriptor = ProcessInfo.processInfo.environment["TINY_SWITCHER_INSTANCE_FD"] {
      guard let fd = Int32(descriptor), fd > STDERR_FILENO,
        fcntl(fd, F_SETFD, FD_CLOEXEC) == 0
      else {
        log("Cannot retain the instance lock for the UI lifetime.")
        exit(1)
      }
      unsetenv("TINY_SWITCHER_INSTANCE_FD")
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let ui = SwitcherUI(capture: Capture())
    ui.output.onFailure = { message in
      log(message)
      exit(1)
    }
    app.delegate = ui
    DispatchQueue.global(qos: .userInitiated).async {
      var reader = IPCReader(descriptor: STDIN_FILENO)
      reader.deliver { result in
        switch result {
        case .success(.some(let message)):
          ui.receive(message)
        case .success(.none):
          ui.output.finish { app.terminate(nil) }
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

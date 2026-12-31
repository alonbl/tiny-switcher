import AppKit
import CoreGraphics
import CoreMedia
import Foundation
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import VideoToolbox

@main
struct Main {
  @MainActor static func main() {
    signal(SIGPIPE, SIG_IGN)
    if CommandLine.arguments.dropFirst().first == "--protocol-fixture" {
      do {
        try Message.checkWireProtocol()
      } catch {
        log("Protocol fixture: \(error)")
        exit(1)
      }
      return
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    if CommandLine.arguments.dropFirst().first == "--overlay-fixture" {
      let fixture = SwitcherUI(capture: FixtureCapture())
      fixture.output.onFailure = { message in
        log(message)
        exit(1)
      }
      app.delegate = fixture
      DispatchQueue.global(qos: .userInitiated).async {
        var reader = IPCReader(descriptor: STDIN_FILENO)
        reader.deliver { result in
          switch result {
          case .success(.some(let message)):
            fixture.receive(message)
            switch message {
            case .show, .select:
              let overlay = fixture.overlay
              guard overlay.cards.indices.contains(overlay.selectedIndex) else { exit(1) }
              let entry = overlay.cards[overlay.selectedIndex].entry
              fixture.output.send(
                .mouse(
                  MouseAction(
                    command: .select, generation: overlay.sessionGeneration,
                    pid: entry.pid, windowID: entry.windowID)))
            default: break
            }
          case .success(.none): fixture.output.finish { app.terminate(nil) }
          case .failure(let error):
            log("Overlay fixture: \(error)")
            exit(1)
          }
        }
      }
      app.run()
      withExtendedLifetime(fixture) {}
      return
    }
    let ui = SwitcherUI(capture: Capture())
    app.delegate = ui
    Task { @MainActor in
      do {
        let data = Data(
          #"{"command":"show","generation":1,"shortcut_ns":123,"mode":"all_windows","selected":0,"entries":[{"pid":1,"window_id":12,"title":"日本語\nTabbed\twindow","app_name":"Test","minimized":false,"closed":false}]}"#
            .utf8)
        let message = try JSONDecoder().decode(Message.self, from: data)
        guard case .show(.allWindows, 0, let entries, 1, 123, nil) = message,
          entries.first?.title == "日本語\nTabbed\twindow"
        else {
          throw UiError("UTF-8/JSON round trip failed")
        }
        try Message.testDecoding()
        try IPCReader.testFraming()
        try await IPCReader.testDelivery()
        try await ResponseOutput.testPipe()
        try ui.testStatusTooltipLifecycle()
        try await ui.testCopyVersionInformation()
        try ui.testProjectPage()
        try ui.testPermissionMenu()
        try ui.testPermissionReset()
        try await ui.testPreviewPermissionRequest()
        try ui.testLoginItem()
        try WindowCard.testWindowStates()
        try ui.testLayout()
        try ui.testResizedLayout()
        try ui.testLayoutReporting()
        try await ui.testHiddenPreparation()
        try ui.testMouseActions()
        try ui.testClosePreservesScrollPosition()
        try ui.testResponseOutput()
        try await ui.testIncrementalCards()
        let image = try await FixtureCapture().image(pid: getpid(), id: 1, fullscreen: nil)
        guard
          let imageData = NSBitmapImageRep(cgImage: image).representation(
            using: .png, properties: [:]),
          let entry = entries.first
        else { throw UiError("Cannot construct favicon fixture") }
        let favicon = try FaviconImages.decode(imageData)
        guard favicon.width == image.width, favicon.height == image.height else {
          throw UiError("Favicon decoder enlarged a tiny bitmap")
        }
        try FaviconImages.testRepresentations()
        try await FaviconImages.testCacheRecovery(imageData)
        try await WindowCard.testFaviconRecovery(imageData)
        try await ui.testInlineFavicons(imageData)
        let faviconCard = WindowCard(entry: entry)
        try faviconCard.testFavicon(favicon)
        withExtendedLifetime(faviconCard) {}
        do {
          _ = try FaviconImages.decode(Data(repeating: 0, count: 256 * 1024 + 1))
          throw UiError("Oversized favicon accepted")
        } catch let error as UiError
          where error.description == "Favicon is invalid or exceeds image limits"
        {}
        try await ui.testPreviewScheduling()
        try await ui.testOverlayMetrics()
        try await ui.testPreviewScrolling()
        if ProcessInfo.processInfo.environment["TINY_SWITCHER_PERF"] == "1" {
          try await ui.measureOverlayInventories()
        }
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
    withExtendedLifetime(ui) {}
  }
}

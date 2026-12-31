import AppKit

@MainActor
final class SwitcherUI: NSObject, NSApplicationDelegate {
  let menuBar: MenuBarController
  let overlay: OverlayController
  let output: ResponseOutput
  private var readinessSent = false

  init(
    capture: any WindowCapturing,
    loginItem: any LoginItemManaging = LoginItem(),
    pasteboard: NSPasteboard = .general,
    openURL: @escaping (URL) -> Bool = { NSWorkspace.shared.open($0) },
    responseOutput: ((Data) throws -> Void)? = nil
  ) {
    output =
      responseOutput.map(ResponseOutput.init(write:)) ?? ResponseOutput(pipe: .standardOutput)
    let overlay = OverlayController(capture: capture, output: output)
    self.overlay = overlay
    menuBar = MenuBarController(
      capture: capture, loginItem: loginItem, pasteboard: pasteboard,
      openURL: openURL, output: output, onNotice: { [weak overlay] in overlay?.setNotice($0) })
    super.init()
    output.onFailure = { [weak menuBar] message in menuBar?.showNotice(message) }
  }

  func applicationDidFinishLaunching(_ notification: Notification) {
    if !readinessSent {
      readinessSent = output.send(.ready)
    }
  }

  func receive(_ message: Message) {
    switch message {
    case .checkClick(let generation, let mouseDownNS):
      overlay.checkClick(generation: generation, mouseDownNS: mouseDownNS)
    case .select(let generation, let selected):
      overlay.select(selected, generation: generation)
    case .prepare(let mode, let selected, let entries, let generation):
      menuBar.clearNotice()
      overlay.prepare(generation: generation, mode: mode, entries: entries, selected: selected)
    case .show(let mode, let selected, let entries, let generation, let shortcutNS, let revision):
      menuBar.clearNotice()
      overlay.show(
        generation: generation, mode: mode, entries: entries, selected: selected,
        shortcutNS: shortcutNS, highlightRevision: revision)
    case .hide:
      overlay.hide()
      menuBar.clearNotice()
    case .resetPreviews: overlay.previews.resetPreviews()
    case .permissions(let accessibility, let listenAccess, let required):
      menuBar.controlPermission.state = accessibility ? .on : .off
      menuBar.inputPermission.state = listenAccess ? .on : .off
      menuBar.inputPermission.isHidden = !required && !listenAccess
    case .error(let text):
      overlay.hide()
      menuBar.showNotice(text)
    case .notice(let text): menuBar.showNotice(text)
    case .pages(let generation, let pages):
      overlay.applyPages(pages, generation: generation)
    case .favicons(let generation, let icons):
      overlay.applyFavicons(icons, generation: generation)
    case .faviconAccess(let available):
      menuBar.reportFaviconAccess(available)
    }
  }
}

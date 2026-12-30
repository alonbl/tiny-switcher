import AppKit

extension SwitcherUI {
  func testResponseOutput() throws {
    var output: [Data] = []
    var fail = false
    var settings: [URL] = []
    let ui = SwitcherUI(
      capture: FixtureCapture(),
      openURL: {
        settings.append($0)
        return true
      },
      responseOutput: {
        if fail { throw UiError("Fixture broken pipe") }
        output.append($0)
      })
    let notification = Notification(name: NSApplication.didFinishLaunchingNotification)
    ui.applicationDidFinishLaunching(notification)
    ui.applicationDidFinishLaunching(notification)
    guard output == [Data("READY\n".utf8)] else {
      throw UiError("Readiness bypassed the shared output or was sent twice")
    }
    guard let menu = ui.menuBar.status.menu else { throw UiError("Menu missing") }
    guard
      menu.item(withTitle: "Allow control of this Mac...")?.toolTip
        == "Turn on tiny-switcher under \(MenuBarController.controlSettingsName)."
    else { throw UiError("Control permission does not name its settings page") }
    for (title, expected) in [
      ("Allow control of this Mac...", "REQUEST_ACCESSIBILITY\n"),
      ("Input Monitoring settings...", "REQUEST_INPUT_MONITORING\n"),
      ("Browser favicons: Full Disk Access...", "REQUEST_FAVICON_ACCESS\n"),
    ] {
      guard let item = menu.item(withTitle: title) else { throw UiError("Missing permission menu") }
      item.isHidden = false
      let before = settings.count
      menu.performActionForItem(at: menu.index(of: item))
      guard output.last == Data(expected.utf8) else {
        throw UiError("Permission request bypassed shared output")
      }
      if expected == "REQUEST_FAVICON_ACCESS\n" {
        guard settings.count == before + 1, settings.last?.query == "Privacy_AllFiles" else {
          throw UiError("Full Disk Access settings did not open on click")
        }
        ui.menuBar.reportFaviconAccess(true)
        ui.menuBar.reportFaviconAccess(false)
        guard settings.count == before + 1 else {
          throw UiError("Cache status reopened Full Disk Access settings")
        }
      }
      fail = true
      let count = output.count
      let opened = settings.count
      menu.performActionForItem(at: menu.index(of: item))
      guard output.count == count, settings.count == opened,
        ui.menuBar.notice.toolTip?.contains("Fixture broken pipe") == true
      else { throw UiError("Failed permission output was presented as success") }
      fail = false
    }
    guard ui.output.send(.quit), output.last == Data("QUIT\n".utf8) else {
      throw UiError("Quit response did not use shared output")
    }
    let broken = SwitcherUI(
      capture: FixtureCapture(), responseOutput: { _ in throw UiError("Fixture broken pipe") })
    broken.applicationDidFinishLaunching(notification)
    guard broken.menuBar.notice.toolTip?.contains("Fixture broken pipe") == true else {
      throw UiError("Failed readiness write was not reported")
    }
    let pipe = Pipe()
    try pipe.fileHandleForReading.close()
    let closed = SwitcherUI(
      capture: FixtureCapture(),
      responseOutput: { try pipe.fileHandleForWriting.write(contentsOf: $0) })
    guard !closed.output.send(.quit),
      closed.menuBar.notice.toolTip?.contains("Cannot send UI response") == true
    else { throw UiError("Broken output pipe was not surfaced") }
    try pipe.fileHandleForWriting.close()
  }

  func testMouseActions() throws {
    var output: [Data] = []
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { output.append($0) })
    let entry = Entry(
      pid: getpid(), windowID: 42, title: "Fixture", appName: "Test", minimized: false,
      closed: false, fullscreen: nil)
    ui.overlay.show(generation: 1, mode: .allWindows, entries: [entry], selected: 0)
    output.removeAll()
    defer { ui.overlay.hide() }
    let card = ui.overlay.cards[0]
    let panel = ui.overlay.panel
    let previous = panel.mouseDispatched
    var order: [UInt64] = []
    panel.mouseDispatched = { order.append($0) }
    panel.dispatchMouseDown(1, hit: ui.overlay.scroll.verticalScroller) { order.append(2) }
    panel.dispatchMouseDown(4, hit: card.closeButton) { order.append(3) }
    panel.mouseDispatched = previous
    guard order == [1, 2, 3, 4] else {
      throw UiError("Scrollbar tracking blocked dispatch or a tile action was acknowledged early")
    }
    let buttonPoint = card.convert(
      NSPoint(x: card.closeButton.frame.midX, y: card.closeButton.frame.midY), to: card.superview)
    guard card.hitTest(buttonPoint) === card.closeButton, !ui.overlay.panel.ignoresMouseEvents
    else {
      throw UiError("Close button is not independently clickable")
    }
    card.closeButton.performClick(nil)
    guard output.count == 1, ui.overlay.panel.isVisible, ui.overlay.cards.count == 1 else {
      throw UiError("Closing a tile selected it or optimistically removed it")
    }
    let close = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any]
    guard close?["command"] as? String == "close", close?["window_id"] as? Int == 42,
      close?["generation"] as? Int == 1, output[0].last == 10
    else { throw UiError("Close action lost its identity or JSON line framing") }
    let previewPoint = card.convert(
      NSPoint(x: card.preview.frame.midX, y: card.preview.frame.midY), to: card.superview)
    guard let body = card.hitTest(previewPoint), body === card,
      let click = NSEvent.mouseEvent(
        with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0,
        windowNumber: ui.overlay.panel.windowNumber, context: nil, eventNumber: 1, clickCount: 1,
        pressure: 1)
    else { throw UiError("Preview body is not clickable") }
    body.mouseDown(with: click)
    guard output.count == 2 else { throw UiError("Preview click did not send exactly one action") }
    let select = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any]
    guard select?["command"] as? String == "select" else {
      throw UiError("Preview click did not select its target")
    }
    ui.overlay.hide()
    ui.overlay.show(generation: 2, mode: .allWindows, entries: [entry], selected: 0)
    let beforeRetiredClick = output.count
    card.closeButton.performClick(nil)
    guard output.count == beforeRetiredClick else {
      throw UiError("Retired tile sent an action into a new session")
    }
    ui.overlay.show(generation: 3, mode: .appWindows, entries: [], selected: 0)
    ui.menuBar.showNotice("Fixture close refused")
    guard ui.overlay.panel.isVisible, ui.overlay.cards.isEmpty,
      ui.overlay.panelMessage.stringValue == "Fixture close refused",
      !ui.overlay.panelMessage.isHidden
    else { throw UiError("Empty grid or action error dismissed the switcher") }
  }
}

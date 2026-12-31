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
    ui.menuBar.menuWillOpen(menu)
    guard output.last == Data("REQUEST_FAVICON_ACCESS\n".utf8),
      let favicon = menu.item(withTitle: "Browser favicons: Full Disk Access...")
    else {
      throw UiError("Opening the menu did not check Safari cache access")
    }
    ui.receive(.faviconAccess(available: true))
    guard favicon.state == .on, ui.menuBar.notice.isHidden, settings.isEmpty else {
      throw UiError("Background cache check did not silently mark readable access")
    }
    ui.receive(.faviconAccess(available: false))
    guard favicon.state == .off, ui.menuBar.notice.isHidden else {
      throw UiError("Background cache check did not clear stale access")
    }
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
        guard item.state == .on, ui.menuBar.notice.toolTip == "Safari favicon cache is readable."
        else {
          throw UiError("Explicit cache check lost its result notice")
        }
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
    panel.mouseDispatched = { timestamp, _ in order.append(timestamp) }
    panel.dispatchMouseDown(1, number: 1, hit: ui.overlay.scroll.verticalScroller) {
      order.append(2)
    }
    panel.dispatchMouseDown(4, number: 2, hit: card.closeButton) { order.append(3) }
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
    let other = Entry(
      pid: getpid(), windowID: 43, title: "Other", appName: "Test", minimized: false,
      closed: false, fullscreen: nil)
    ui.overlay.show(generation: 1, mode: .allWindows, entries: [entry, other], selected: 0)
    let target = ui.overlay.cards[1]
    for view in [target.preview, target.icon] {
      output.removeAll()
      let point = view.convert(NSPoint(x: view.bounds.midX, y: view.bounds.midY), to: nil)
      guard
        let click = NSEvent.mouseEvent(
          with: .leftMouseDown, location: point, modifierFlags: [.command],
          timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
          context: nil, eventNumber: 2, clickCount: 1, pressure: 1),
        let timestamp = click.cgEvent?.timestamp
      else { throw UiError("Cannot create tile click") }
      panel.sendEvent(click)
      guard output.count == 2,
        let action = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any],
        let receipt = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any],
        action["command"] as? String == "select", action["window_id"] as? Int == 43,
        action["mouse_down_ns"] as? UInt64 == timestamp,
        action["event_number"] as? Int == 2, receipt["event_number"] as? Int == 2,
        receipt["command"] as? String == "dispatched",
        receipt["mouse_down_ns"] as? UInt64 == timestamp
      else { throw UiError("Command-click lost the tile action or its mouse-down identity") }
    }
    ui.overlay.hide()
    ui.overlay.show(generation: 2, mode: .allWindows, entries: [entry], selected: 0)
    let beforeRetiredClick = output.count
    card.closeButton.performClick(nil)
    guard output.count == beforeRetiredClick else {
      throw UiError("Retired tile sent an action into a new session")
    }
    for closed in [false, true] {
      let app = Entry(
        pid: getpid(), windowID: nil, title: "Test", appName: "Test",
        minimized: false, closed: closed, fullscreen: nil)
      ui.overlay.show(generation: 2, mode: .allWindows, entries: [app], selected: 0)
      output.removeAll()
      ui.overlay.cards[0].closeButton.performClick(nil)
      guard output.count == 1,
        let action = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any],
        action["command"] as? String == (closed ? "close" : "quit"),
        action["pid"] as? Int32 == getpid(), action["window_id"] == nil,
        ui.overlay.panel.isVisible
      else { throw UiError("App-only X did not target the displayed application") }
    }
    ui.overlay.show(generation: 3, mode: .appWindows, entries: [], selected: 0)
    ui.menuBar.showNotice("Fixture close refused")
    guard ui.overlay.panel.isVisible, ui.overlay.cards.isEmpty,
      ui.overlay.panelMessage.stringValue == "Fixture close refused",
      !ui.overlay.panelMessage.isHidden
    else { throw UiError("Empty grid or action error dismissed the switcher") }
  }
}

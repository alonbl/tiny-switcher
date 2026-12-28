import AppKit

extension SwitcherUI {
  func testLayout() throws {
    let entries = (0..<40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0 + 1), title: "Window \($0) - Test", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    overlay.render(mode: .appWindows, entries: entries, selected: 39)
    guard overlay.scroll.documentVisibleRect.contains(overlay.cards[39].frame),
      overlay.rows.subviews.count == 40, !overlay.panel.canBecomeKey, overlay.panelMessage.isHidden,
      overlay.scroll.frame == overlay.panel.contentView?.bounds.insetBy(dx: 16, dy: 16)
    else {
      throw UiError("Selected row is not visible or panel steals keyboard focus")
    }
    overlay.panel.orderFrontRegardless()
    try overlay.cards[39].testIconOverlayLayout()
    receive(.error("Fixture permission notice"))
    guard !overlay.panel.isVisible, menuBar.notice.toolTip == "Fixture permission notice" else {
      throw UiError("Permission/error notice left the switcher overlay visible")
    }
  }

  func testClosePreservesScrollPosition() throws {
    var output: [Data] = []
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { output.append($0) })
    defer { ui.overlay.hide() }
    var entries = (1...40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Window \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.overlay.sessionGeneration = 1
    ui.overlay.render(mode: .allWindows, entries: entries, selected: 0)
    ui.overlay.presentation = .visible
    ui.overlay.rows.scrollToVisible(ui.overlay.cards[25].frame)
    let origin = ui.overlay.scroll.documentVisibleRect.origin
    guard origin.y > 0 else { throw UiError("Fixture did not scroll away from the first row") }
    ui.overlay.cards[25].closeButton.performClick(nil)
    guard output.count == 1 else { throw UiError("Scrolled close did not send its action") }
    entries.remove(at: 25)
    ui.overlay.render(mode: .allWindows, entries: entries, selected: 0)
    guard ui.overlay.scroll.documentVisibleRect.origin == origin else {
      throw UiError("Closing an unselected window jumped back to the keyboard selection")
    }
    entries.removeFirst()
    ui.overlay.render(mode: .allWindows, entries: entries, selected: 0)
    guard ui.overlay.scroll.documentVisibleRect.origin == origin else {
      throw UiError("Replacing a closed selection moved the scrolled viewport")
    }
    ui.receive(.select(generation: 2, selected: 1))
    ui.receive(.select(generation: 1, selected: entries.count))
    guard ui.overlay.selectedIndex == 0 else {
      throw UiError("Accepted stale or invalid selection")
    }
    ui.receive(.select(generation: 1, selected: entries.count - 1))
    guard ui.overlay.scroll.documentVisibleRect.contains(ui.overlay.cards.last!.frame) else {
      throw UiError("Keyboard navigation did not reveal the new selection")
    }
    let lastRow = ui.overlay.cards.last!.frame.minY
    let remaining = ui.overlay.cards.firstIndex { $0.frame.minY == lastRow }!
    while entries.count > remaining {
      let bottom = ui.overlay.scroll.documentVisibleRect.minY
      entries.removeLast()
      ui.overlay.render(mode: .allWindows, entries: entries, selected: entries.count - 1)
      let expected = min(
        bottom, max(0, ui.overlay.rows.bounds.height - ui.overlay.scroll.contentSize.height))
      guard abs(ui.overlay.scroll.documentVisibleRect.minY - expected) < 0.5 else {
        throw UiError("Closing the selected last window did not preserve a valid scroll position")
      }
    }
    ui.overlay.sessionGeneration = 2
    ui.overlay.render(mode: .allWindows, entries: entries, selected: 0)
    guard ui.overlay.scroll.documentVisibleRect.contains(ui.overlay.cards[0].frame) else {
      throw UiError("A new switching session did not reveal its initial selection")
    }
  }

  func testLayoutReporting() throws {
    var output: [Data] = []
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { output.append($0) })
    defer { ui.overlay.hide() }
    let entries = (1...40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.overlay.sessionGeneration = 1
    ui.overlay.show(mode: .allWindows, entries: entries, selected: 0)
    guard output.count == 1,
      let layout = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any],
      layout["command"] as? String == "layout", layout["generation"] as? Int == 1,
      layout["columns"] as? Int == ui.overlay.cards.prefix(while: { $0.frame.minY == 0 }).count
    else { throw UiError("UI did not report the actual grid columns") }
    let first = ui.overlay.cards[0]
    let last = ui.overlay.cards[39]
    let untouched = ui.overlay.cards[20]
    untouched.needsLayout = true
    let revision = untouched.previewRevision
    ui.overlay.show(mode: .allWindows, entries: entries, selected: 39)
    guard output.count == 1, ui.overlay.scroll.documentVisibleRect.contains(last.frame),
      first.layer?.borderWidth == 0, last.layer?.borderWidth == 3,
      untouched.needsLayout, untouched.previewRevision == revision
    else {
      throw UiError("Selection update repeated layout feedback or failed to reveal its tile")
    }
    ui.overlay.hide()
    ui.overlay.sessionGeneration = 2
    ui.overlay.show(mode: .allWindows, entries: entries, selected: 0)
    guard output.count == 2, ui.overlay.cards[0] !== first,
      ui.overlay.scroll.documentVisibleRect.contains(ui.overlay.cards[0].frame),
      let layout = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any],
      layout["generation"] as? Int == 2
    else { throw UiError("A new session did not report its layout") }
  }
}

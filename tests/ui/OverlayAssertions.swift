import AppKit

extension SwitcherUI {
  func testResizedLayout() throws {
    @MainActor final class Display {
      var frame = NSRect(x: 0, y: 0, width: 900, height: 450)
    }
    let display = Display()
    var output: [Data] = []
    let overlay = OverlayController(
      capture: FixtureCapture(), output: ResponseOutput { output.append($0) },
      panelFrame: { display.frame })
    defer { overlay.hide() }
    let entries = (1...40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    overlay.prepare(generation: 1, mode: .allWindows, entries: entries, selected: 32)
    let cards = overlay.cards
    func notify() {
      NotificationCenter.default.post(
        name: NSApplication.didChangeScreenParametersNotification, object: NSApp)
    }
    display.frame.size.width = 500
    notify()
    guard overlay.scroll.documentVisibleRect.contains(cards[32].frame), output.count == 2,
      !overlay.panel.isVisible, !overlay.previews.capturing,
      let layout = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any],
      layout["columns"] as? Int == 2, layout["generation"] as? Int == 1
    else {
      throw UiError("Narrower grid lost the previously visible selection")
    }
    overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 32)
    guard output.count == 3, layout["presented_ns"] == nil,
      let shown = try JSONSerialization.jsonObject(with: output[2]) as? [String: Any],
      let presented = shown["presented_ns"] as? UInt64
    else { throw UiError("Prepared and presented layouts did not distinguish mouse delivery") }
    overlay.rows.scrollToVisible(cards[8].frame)
    display.frame.size.width = 900
    notify()
    notify()
    guard overlay.scroll.documentVisibleRect.contains(cards[8].frame), output.count == 4,
      let resized = try JSONSerialization.jsonObject(with: output[3]) as? [String: Any],
      let moved = resized["presented_ns"] as? UInt64, moved > presented,
      overlay.cards.elementsEqual(cards, by: { $0 === $1 }),
      Set(overlay.previews.pending) == Set(overlay.visibleCards)
    else {
      throw UiError("Resize undid manual scrolling away from the selection")
    }
    overlay.checkClick(generation: 2, mouseDownNS: 30)
    overlay.checkClick(generation: 1, mouseDownNS: 40)
    guard output.count == 5,
      let reply = try JSONSerialization.jsonObject(with: output[4]) as? [String: Any],
      reply["checked_mouse_down_ns"] as? UInt64 == 40, reply["presented_ns"] as? UInt64 == moved
    else { throw UiError("Click check did not acknowledge the current layout in order") }
    overlay.select(16, generation: 1)
    let remaining = Array(entries.dropFirst(12))
    overlay.show(generation: 1, mode: .allWindows, entries: remaining, selected: 4)
    guard overlay.cards[4] === cards[16],
      overlay.scroll.documentVisibleRect.contains(cards[16].frame)
    else {
      throw UiError("Removing earlier rows scrolled the surviving selection out of view")
    }
    let placeholders = (1...24).map {
      Entry(
        pid: getpid() + Int32($0), windowID: nil, title: "Closed", appName: "Test",
        minimized: false, closed: true, fullscreen: nil)
    }
    let replacement = placeholders + [entries[39]]
    overlay.show(
      generation: 2, mode: .allWindows, entries: [entries[0]] + replacement, selected: 0)
    overlay.show(
      generation: 2, mode: .allWindows, entries: replacement, selected: placeholders.count)
    guard overlay.scroll.documentVisibleRect.contains(overlay.cards[placeholders.count].frame)
    else {
      throw UiError("Closing a visible selection left its distant replacement off-screen")
    }
  }

  func testLayout() throws {
    let entries = (0..<40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0 + 1), title: "Window \($0) - Test", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    overlay.prepare(generation: 1, mode: .appWindows, entries: entries, selected: 39)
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
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
    output.removeAll()
    ui.overlay.rows.scroll(NSPoint(x: 0, y: ui.overlay.cards[0].frame.maxY))
    let origin = ui.overlay.scroll.documentVisibleRect.origin
    guard !ui.overlay.isVisible(ui.overlay.cards[0]),
      let closeIndex = ui.overlay.cards.firstIndex(where: { ui.overlay.isVisible($0) })
    else { throw UiError("Fixture did not scroll away from the first row") }
    ui.overlay.cards[closeIndex].closeButton.performClick(nil)
    guard output.count == 1 else { throw UiError("Scrolled close did not send its action") }
    entries.remove(at: closeIndex)
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
    guard ui.overlay.scroll.documentVisibleRect.origin == origin else {
      throw UiError("Closing an unselected window jumped back to the keyboard selection")
    }
    entries.removeFirst()
    output.removeAll()
    ui.overlay.show(
      generation: 1, mode: .allWindows, entries: entries, selected: 0, highlightRevision: 12)
    guard output.isEmpty else { throw UiError("Acknowledged an off-screen replacement") }
    guard ui.overlay.scroll.documentVisibleRect.origin == origin else {
      throw UiError("Replacing a closed selection moved the scrolled viewport")
    }
    ui.receive(.select(generation: 2, selected: 1))
    ui.receive(.select(generation: 1, selected: entries.count))
    guard ui.overlay.selectedIndex == 0 else {
      throw UiError("Accepted stale or invalid selection")
    }
    ui.overlay.show(
      generation: 1, mode: .allWindows, entries: entries, selected: 0, highlightRevision: 12)
    guard ui.overlay.scroll.documentVisibleRect.origin == origin else {
      throw UiError("An unchanged snapshot reset manual scrolling")
    }
    ui.receive(.select(generation: 1, selected: 0))
    guard output.count == 1,
      let receipt = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any],
      receipt["command"] as? String == "highlighted", receipt["revision"] as? Int == 12
    else { throw UiError("Revealing the replacement did not acknowledge its revision") }
    guard ui.overlay.scroll.documentVisibleRect.contains(ui.overlay.cards[0].frame) else {
      throw UiError("Coalesced keyboard navigation left the selection off-screen")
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
      ui.overlay.show(
        generation: 1, mode: .allWindows, entries: entries, selected: entries.count - 1)
      let expected = min(
        bottom, max(0, ui.overlay.rows.bounds.height - ui.overlay.scroll.contentSize.height))
      guard abs(ui.overlay.scroll.documentVisibleRect.minY - expected) < 0.5 else {
        throw UiError("Closing the selected last window did not preserve a valid scroll position")
      }
    }
    ui.overlay.show(generation: 2, mode: .allWindows, entries: entries, selected: 0)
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
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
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
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 39)
    guard output.count == 1, ui.overlay.scroll.documentVisibleRect.contains(last.frame),
      first.layer?.borderWidth == 0, last.layer?.borderWidth == 3,
      untouched.needsLayout, untouched.previewRevision == revision
    else {
      throw UiError("Selection update repeated layout feedback or failed to reveal its tile")
    }
    var updated = entries
    updated[39] = Entry(
      pid: getpid(), windowID: 40, title: "Changed", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    ui.overlay.show(generation: 1, mode: .allWindows, entries: updated, selected: 39)
    guard last.title.stringValue == "Test: Changed", untouched.needsLayout, output.count == 1
    else { throw UiError("Updating a single title unnecessarily laid out unrelated cards") }
    ui.overlay.hide()
    ui.overlay.show(generation: 2, mode: .allWindows, entries: entries, selected: 0)
    guard output.count == 2, ui.overlay.cards[0] !== first,
      ui.overlay.scroll.documentVisibleRect.contains(ui.overlay.cards[0].frame),
      let layout = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any],
      layout["generation"] as? Int == 2
    else { throw UiError("A new session did not report its layout") }
  }
}

import AppKit

extension WindowCard {
  func testIconOverlayLayout() throws {
    guard preview.frame.intersects(iconBacking.frame), icon.frame.contains(iconBacking.frame),
      bounds.contains(browserBadge.frame), icon.frame.intersects(browserBadge.frame),
      icon.frame.midX > preview.frame.midX, icon.frame.minY < preview.frame.minY,
      bounds.contains(iconBacking.frame), icon.frame.maxX > preview.frame.maxX,
      iconBacking.frame.maxX > preview.frame.maxX, iconBacking.frame.minY < preview.frame.minY,
      abs((icon.frame.maxX - preview.frame.maxX) - (preview.frame.minY - icon.frame.minY)) < 0.001,
      title.frame.minX == preview.frame.minX, title.frame.width == bounds.width - 20,
      preview.frame.contains(closeButton.frame),
      preview.frame.contains(previewMessage.frame), !previewMessage.frame.intersects(title.frame),
      title.frame.maxY < min(iconBacking.frame.minY, browserBadge.frame.minY),
      subviews.first === preview
    else {
      throw UiError("Icon overlay obscures the title or does not straddle the bottom-right edge")
    }
    let iconPoint = convert(NSPoint(x: icon.frame.midX, y: icon.frame.midY), to: superview)
    guard hitTest(iconPoint) === self else {
      throw UiError("Overlaid icon does not select its window card")
    }
  }

  static func testWindowStates() throws {
    let states: [(Bool, Bool?, String?)] = [
      (false, nil, nil), (false, false, nil),
      (true, false, "Minimized"), (false, true, "Full-screen"), (true, true, "Minimized"),
    ]
    for (minimized, fullscreen, expected) in states {
      let entry = Entry(
        pid: getpid(), windowID: 42, title: "Fixture", appName: "Test",
        minimized: minimized, closed: false, fullscreen: fullscreen)
      let card = WindowCard(entry: entry)
      card.frame = NSRect(x: 0, y: 0, width: 200, height: 180)
      card.layoutSubtreeIfNeeded()
      guard card.stateBadge.isHidden == (expected == nil), card.stateBadge.toolTip == expected
      else {
        throw UiError("Window state badge does not reflect the reported state")
      }
      if expected != nil {
        guard card.stateBadge.image != nil, card.preview.frame.contains(card.stateBadge.frame),
          card.stateBadge.frame.maxX < card.preview.frame.midX,
          card.stateBadge.frame.maxY < card.preview.frame.midY,
          !card.stateBadge.frame.intersects(card.previewMessage.frame)
        else {
          throw UiError("Window state badge is not clearly placed at the preview's bottom-left")
        }
      }
    }
    let closed = WindowCard(
      entry: Entry(
        pid: getpid(), windowID: nil, title: "Closed", appName: "Test",
        minimized: false, closed: true, fullscreen: nil))
    guard !closed.closedSymbol.isHidden, closed.closedSymbol.image != nil,
      closed.previewMessage.stringValue == "[Closed]", closed.stateBadge.isHidden
    else { throw UiError("Windowless app did not display a neutral closed marker") }
    let confirmed = closed.entry
    closed.update(
      Entry(
        pid: getpid(), windowID: nil, title: "Test", appName: "Test",
        minimized: false, closed: false, fullscreen: nil))
    guard closed.closeButton.isEnabled, closed.closeButton.toolTip == "Quit Test",
      closed.previewMessage.stringValue == "[Application]"
    else { throw UiError("Unresolved app lost its quit action or application label") }
    closed.update(confirmed)
    guard closed.closeButton.isEnabled else { throw UiError("Windowless app cannot quit") }
  }
}

extension SwitcherUI {
  func testIncrementalCards() async throws {
    let fixture = FixtureCapture()
    var output: [Data] = []
    let ui = SwitcherUI(capture: fixture, responseOutput: { output.append($0) })
    defer {
      fixture.paused = false
      ui.overlay.hide()
    }
    let entries = (1...3).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.overlay.prepare(
      generation: 1, mode: .allWindows, entries: Array(entries.prefix(2)), selected: 0)
    let first = ui.overlay.cards[0]
    let second = ui.overlay.cards[1]
    let image = try await fixture.image(pid: getpid(), id: 1, fullscreen: nil)
    first.preview.image = NSImage(cgImage: image, size: .zero)
    first.showFavicon(image)
    let preview = first.preview.image
    let icon = first.icon.image
    let clears = fixture.clears
    let renamed = Entry(
      pid: getpid(), windowID: 1, title: "Renamed", appName: "Test",
      minimized: true, closed: false, fullscreen: nil)
    fixture.paused = true
    ui.overlay.show(
      generation: 1, mode: .allWindows, entries: [entries[1], renamed, entries[2]], selected: 1)
    guard ui.overlay.cards[0] === second, ui.overlay.cards[1] === first,
      first.preview.image === preview, first.icon.image === icon, !first.browserBadge.isHidden,
      first.title.stringValue == "Test: Renamed", first.stateBadge.toolTip == "Minimized",
      fixture.clears == clears
    else { throw UiError("Metadata updates or insertion discarded retained cards and images") }
    output.removeAll()
    first.closeButton.performClick(nil)
    guard output.count == 1 else { throw UiError("Updated card lost its mouse action") }
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    while ui.overlay.previews.inFlight == nil {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Capture did not start")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    guard ui.overlay.previews.inFlight === first else {
      throw UiError("Selected updated card was not captured")
    }
    ui.overlay.show(
      generation: 1, mode: .allWindows, entries: [entries[1], entries[0], entries[2]], selected: 1)
    fixture.pauseOnNextRequest = true
    fixture.paused = false
    while !fixture.paused {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Metadata-retired capture did not finish")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    guard first.preview.image === preview, first.stateBadge.isHidden,
      ui.overlay.previews.inFlight === first
    else {
      throw UiError("A pre-update capture replaced the retained preview or left a stale badge")
    }
    ui.overlay.show(
      generation: 1, mode: .allWindows, entries: [entries[1], entries[2]], selected: 0)
    first.closeButton.performClick(nil)
    guard output.count == 1, first.preview.image == nil, first.icon.image === first.appIcon else {
      throw UiError("Retired card retained images or emitted an action")
    }
    fixture.paused = false
    while ui.overlay.previews.capturing {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Retired capture did not finish")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    guard first.preview.image == nil, ui.overlay.cards[0] === second else {
      throw UiError("Retired capture repopulated a removed card")
    }
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
    guard ui.overlay.cards[0] !== first, ui.overlay.cards[1] === second else {
      throw UiError("Reinserted window reused a retired card")
    }
    first.closeButton.performClick(nil)
    guard output.count == 1 else { throw UiError("Retired identity selected its replacement") }
  }
}

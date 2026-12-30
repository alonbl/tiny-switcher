import AppKit
import ScreenCaptureKit

extension SwitcherUI {
  func measureOverlayInventories() async throws {
    for count in [40, 100, 250, 500] {
      let fixture = FixtureCapture()
      let overlay = OverlayController(
        capture: fixture, output: ResponseOutput { _ in },
        panelFrame: { NSRect(x: 0, y: 0, width: 900, height: 450) })
      defer { overlay.hide() }
      var entries = (1...count).map {
        Entry(
          pid: getpid(), windowID: UInt32($0), title: "Window \($0)", appName: "Fixture",
          minimized: false, closed: false, fullscreen: nil)
      }
      let start = ProcessInfo.processInfo.systemUptime
      overlay.prepare(generation: 1, mode: .allWindows, entries: entries, selected: 0)
      let prepared = ProcessInfo.processInfo.systemUptime
      overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
      let shown = ProcessInfo.processInfo.systemUptime
      overlay.select(count - 1, generation: 1)
      let selected = ProcessInfo.processInfo.systemUptime
      try await waitUntil { !overlay.previews.capturing }
      let visible = overlay.visibleCards
      guard fixture.requests.first == UInt32(count), fixture.requests.count == visible.count,
        visible.allSatisfy({ $0.preview.image != nil }),
        overlay.cards.count(where: { $0.preview.image != nil }) == visible.count
      else { throw UiError("Large inventory did not limit previews to visible tiles") }
      entries[count - 1] = Entry(
        pid: getpid(), windowID: UInt32(count), title: "Updated", appName: "Fixture",
        minimized: false, closed: false, fullscreen: nil)
      let update = ProcessInfo.processInfo.systemUptime
      overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: count - 1)
      let updated = ProcessInfo.processInfo.systemUptime
      log(
        String(
          format: "tiles=%d previews=%d prepare_ms=%.2f show_ms=%.2f select_ms=%.2f title_ms=%.2f",
          count, visible.count, (prepared - start) * 1000, (shown - prepared) * 1000,
          (selected - shown) * 1000, (updated - update) * 1000))
    }
  }

  func testOverlayMetrics() async throws {
    let fixture = FixtureCapture()
    fixture.failIDs = [2]
    var reports: [String] = []
    let overlay = OverlayController(
      capture: fixture, output: ResponseOutput { _ in }, metricsOutput: { reports.append($0) })
    defer { overlay.hide() }
    let entries = (1...3).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Private title", appName: "Private app",
        minimized: false, closed: false, fullscreen: nil)
    }
    overlay.prepare(generation: 1, mode: .allWindows, entries: entries, selected: 1)
    overlay.hide()
    overlay.show(generation: 2, mode: .allWindows, entries: entries, selected: 1)
    try await waitUntil { !overlay.previews.capturing }
    guard overlay.metrics?.summary.contains("selected_preview_ms=none") == true else {
      throw UiError("A failed selection was counted as a displayed preview")
    }
    overlay.select(0, generation: 2)
    overlay.hide()
    guard reports.count == 1, let report = reports.first,
      !report.contains("none"), !report.contains("Private"),
      report.contains("inventory_reloads=0 captures=3"),
      report.contains("failures=1 peak_images=2")
    else { throw UiError("Overlay metrics did not aggregate a visible session") }
  }

  private func waitUntil(_ condition: () -> Bool) async throws {
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    while !condition() {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Preview scheduler did not reach the expected state")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
  }

  func testPreviewScrolling() async throws {
    let fixture = FixtureCapture()
    let ui = SwitcherUI(capture: fixture, responseOutput: { _ in })
    defer {
      fixture.paused = false
      ui.overlay.hide()
    }
    let entries = (1...64).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    fixture.paused = true
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
    try await waitUntil { fixture.requests == [1] }
    let first = ui.overlay.cards[0]
    let last = ui.overlay.cards[63]
    let revision = first.previewRevision
    ui.overlay.rows.scrollToVisible(last.frame)
    let viewport = ui.overlay.scroll.documentVisibleRect
    guard ui.overlay.visibleCards == ui.overlay.cards.filter({ viewport.intersects($0.frame) }),
      first.previewRevision != revision, first.lastAttempt == nil,
      ui.overlay.previews.pending.contains(where: { $0 === last }),
      ui.overlay.previews.pending.allSatisfy({ viewport.intersects($0.frame) })
    else { throw UiError("Scrolling did not immediately retire and reprioritize previews") }

    // Move a queued card without another clip notification to exercise the dequeue guard.
    let moved = ui.overlay.previews.pending.first { $0 !== last }!
    moved.frame = first.frame
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard last.preview.image != nil, first.preview.image == nil,
      !fixture.requests.contains(moved.entry.windowID!), fixture.maximumActive == 1
    else { throw UiError("The scheduler captured or displayed an offscreen tile") }
    ui.overlay.rows.scrollToVisible(first.frame)
    guard last.preview.image == nil, ui.overlay.previews.pending.contains(where: { $0 === first })
    else {
      throw UiError("Scrolling back retained an offscreen image or skipped a visible tile")
    }
    fixture.paused = true
    try await waitUntil { ui.overlay.previews.inFlight === first }
    ui.overlay.rows.scrollToVisible(last.frame)
    let count = fixture.requests.count
    fixture.denyNextRequest = true
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard fixture.requests.count == count, !ui.overlay.visibleCards.isEmpty,
      ui.overlay.visibleCards.allSatisfy({
        $0.preview.image == nil && $0.previewMessage.stringValue.contains("Permission required")
      })
    else { throw UiError("An offscreen capture failed to retire the visible preview batch") }
  }

  private func testCaptureGeometry() throws {
    let key = Entry.Identity(pid: 1, windowID: 10)
    let other = Entry.Identity(pid: 2, windowID: 10)
    var inventory = CaptureInventory<CGSize>()
    let initial = CGSize(width: 120, height: 80)
    let resized = CGSize(width: 400, height: 800)
    let fullscreen = CGSize(width: 1920, height: 1080)
    inventory.replace([other: resized], now: 0)
    guard inventory.take(key, now: 0) == nil, inventory.recentlyMissing(key, now: 0.1),
      inventory.take(other, now: 0.1) == resized, !inventory.recentlyMissing(other, now: 0.1),
      !inventory.recentlyMissing(key, now: 0.3)
    else { throw UiError("A missing window discarded other frames or blocked a fresh lookup") }
    inventory.replace([key: initial, other: resized], now: 0)
    guard inventory.take(key, now: 0) == initial,
      inventory.take(key, now: 0.1) == nil, inventory.take(other, now: 0.1) == resized
    else {
      throw UiError("A capture reused its old geometry or consumed a different PID's frame")
    }
    for (frame, width, height) in [
      (resized, 160, 320), (fullscreen, 512, 288), (initial, 240, 160),
    ] {
      inventory.replace([key: frame, other: initial], now: 1)
      guard let size = inventory.take(key, now: 1),
        inventory.take(key, now: 1.1) == nil, inventory.take(other, now: 4) == nil
      else { throw UiError("A refresh or newly visible tile kept stale window geometry") }
      let dimensions = try CaptureDimensions(size: size)
      guard dimensions.width == width, dimensions.height == height else {
        throw UiError("Preview dimensions did not follow resizing or full-screen transitions")
      }
    }
    guard (try? CaptureDimensions(size: .zero)) == nil else {
      throw UiError("An empty capture frame was accepted")
    }
  }

  private func testCaptureRetry() async throws {
    let capture = Capture()
    let fixture = FixtureCapture()
    let failure = NSError(
      domain: SCStreamError.errorDomain, code: SCStreamError.Code.internalError.rawValue)
    let retry = { try await fixture.image(pid: getpid(), id: 10, fullscreen: false) }
    _ = try await capture.captureWithRetry(screenshot: { throw failure }, retry: retry)
    do {
      _ = try await capture.captureWithRetry(
        screenshot: { throw PreviewPermissionDenied() }, retry: retry)
      throw UiError("Retried a permission denial")
    } catch is PreviewPermissionDenied {}
    do {
      _ = try await capture.captureWithRetry(
        screenshot: {
          capture.clear()
          throw failure
        }, retry: retry)
      throw UiError("Retried a retired capture")
    } catch is CancellationError {}
    guard fixture.requests == [10] else { throw UiError("Unexpected sample buffer retry count") }
  }

  func testPreviewScheduling() async throws {
    try await testCaptureRetry()
    try testCaptureGeometry()
    let fixture = FixtureCapture()
    let ui = SwitcherUI(capture: fixture)
    let entries = (1...3).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    let cards = entries.map { WindowCard(entry: $0) }
    cards[0].lastAttempt = 1
    cards[2].lastAttempt = 2
    let scheduler = ui.overlay.previews
    let waiting = scheduler.prioritize(cards, selected: cards[2], now: 3)
    let due = scheduler.prioritize(cards, selected: cards[2], now: 5)
    guard waiting.cards == [cards[1]], waiting.deadline == 4,
      due.cards == [cards[1], cards[2], cards[0]], due.deadline == nil
    else { throw UiError("Preview priority or refresh deadline changed") }
    let images = try await ui.testCapturedGrid(entries: entries)
    guard images.count == 3, Set(fixture.requests) == Set([1, 2, 3]), fixture.maximumActive == 1
    else {
      throw UiError("Unselected tiles were not captured serially")
    }
    fixture.paused = true
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    let requests = fixture.requests.count
    var renamed = entries
    renamed[0] = Entry(
      pid: getpid(), windowID: 1, title: "Updated", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    ui.overlay.show(generation: 1, mode: .allWindows, entries: renamed, selected: 0)
    guard ui.overlay.cards[0].title.stringValue == "Test: Updated" else {
      throw UiError("An in-flight preview blocked a title change")
    }
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 2)
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard !fixture.requests.dropFirst(requests).contains(1) else {
      throw UiError("A title-only change restarted an in-flight preview")
    }
    guard ui.overlay.cards.allSatisfy({ $0.preview.image != nil }) else {
      throw UiError("Changing selection discarded other tiles' captures")
    }
    let timer = ui.overlay.previews.refreshTimer
    ui.overlay.previews.requestPreviews()
    guard let firstAttempt = ui.overlay.cards.compactMap(\.lastAttempt).min(),
      ui.overlay.previews.refreshDeadline == firstAttempt + 3,
      timer?.isValid == true, timer?.timeInterval == 0, ui.overlay.previews.refreshTimer === timer
    else { throw UiError("The next refresh did not keep the earliest one-shot deadline") }
    let previousImages = ui.overlay.cards.map(\.preview.image)
    fixture.paused = true
    fixture.failIDs = [2]
    for card in ui.overlay.cards { card.lastAttempt = nil }
    ui.overlay.previews.requestPreviews()
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    guard
      zip(ui.overlay.cards, previousImages).allSatisfy({
        $0.preview.image === $1 && $0.previewMessage.isHidden
      })
    else {
      throw UiError("Refreshing disturbed an existing preview")
    }
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards[1].preview.image === previousImages[1],
      ui.overlay.cards[1].previewMessage.stringValue
        == "Previous capture\nFixture capture unavailable"
    else {
      throw UiError("A refresh failure discarded the previous image or hid its error")
    }
    fixture.paused = true
    fixture.failIDs = []
    for card in ui.overlay.cards { card.lastAttempt = nil }
    ui.overlay.select(1, generation: 1)
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    guard ui.overlay.cards[1].preview.image === previousImages[1],
      ui.overlay.cards[1].previewMessage.stringValue
        == "Previous capture\nFixture capture unavailable"
    else {
      throw UiError("Retrying a failed refresh toggled its existing preview message")
    }
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards.allSatisfy({ $0.previewMessage.isHidden && $0.lastError == nil }) else {
      throw UiError("Successful refresh retained an obsolete error")
    }
    fixture.paused = true
    for card in ui.overlay.cards { card.lastAttempt = nil }
    ui.overlay.previews.requestPreviews()
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    fixture.allowed = false
    ui.overlay.previews.requestPreviews()
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard
      ui.overlay.cards.allSatisfy({
        $0.preview.image == nil && !$0.previewMessage.isHidden
          && $0.previewMessage.stringValue.contains("Permission required")
      })
    else { throw UiError("Permission loss retained or restored a preview") }
    fixture.allowed = true
    ui.overlay.previews.requestPreviews()
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards.allSatisfy({ $0.preview.image != nil && $0.previewMessage.isHidden })
    else { throw UiError("Permission recovery did not refresh visible previews") }
    for deniedByCapture in [true, false] {
      let before = fixture.requests.count
      fixture.paused = true
      fixture.denyNextRequest = deniedByCapture
      for card in ui.overlay.cards { card.lastAttempt = nil }
      ui.overlay.previews.requestPreviews()
      try await waitUntil { ui.overlay.previews.inFlight != nil }
      fixture.allowed = deniedByCapture
      fixture.paused = false
      try await waitUntil { !ui.overlay.previews.capturing }
      guard fixture.requests.count == before + 1,
        ui.overlay.cards.allSatisfy({
          $0.preview.image == nil && $0.previewMessage.stringValue.contains("Permission required")
        })
      else { throw UiError("Permission loss during capture did not retire the batch") }
      fixture.allowed = true
      ui.overlay.previews.requestPreviews()
      try await waitUntil { !ui.overlay.previews.capturing }
      guard ui.overlay.cards.allSatisfy({ $0.preview.image != nil }) else {
        throw UiError("Preview batch did not recover after permission loss")
      }
    }
    ui.overlay.hide()
    fixture.paused = true
    ui.overlay.show(generation: 2, mode: .allWindows, entries: entries, selected: 1)
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    let retiredCards = ui.overlay.cards
    ui.overlay.hide()
    try await waitUntil { !ui.overlay.previews.capturing }
    fixture.paused = false
    guard ui.overlay.cards.isEmpty, ui.overlay.rows.subviews.isEmpty,
      retiredCards.allSatisfy({ $0.superview == nil && $0.preview.image == nil }),
      ui.overlay.previews.pending.isEmpty, !ui.overlay.previews.capturing
    else {
      throw UiError("A retired capture repopulated the hidden grid")
    }
    fixture.failIDs = [2]
    ui.overlay.show(generation: 3, mode: .allWindows, entries: entries, selected: 1)
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards[0].preview.image != nil, ui.overlay.cards[2].preview.image != nil,
      ui.overlay.cards[1].preview.image == nil, ui.overlay.cards[1].lastError != nil
    else {
      throw UiError("One failed capture blocked or misrepresented other tiles")
    }
    ui.overlay.hide()

    let closed = Entry(
      pid: getpid(), windowID: nil, title: "Closed app", appName: "Test",
      minimized: false, closed: true, fullscreen: nil)
    let unresolved = Entry(
      pid: getpid() + 1, windowID: nil, title: "Unresolved app", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    fixture.failIDs = [1]
    let requestCount = fixture.requests.count
    ui.overlay.show(
      generation: 4, mode: .allWindows, entries: [closed, unresolved, entries[0]], selected: 0)
    try await waitUntil { !ui.overlay.previews.capturing }
    for card in ui.overlay.cards { card.layoutSubtreeIfNeeded() }
    guard ui.overlay.cards[0].previewMessage.stringValue == "[Closed]",
      ui.overlay.cards[1].previewMessage.stringValue == "[Application]",
      ui.overlay.cards[2].previewMessage.stringValue
        == "Preview unavailable\nFixture capture unavailable",
      ui.overlay.cards[2].previewMessage.toolTip?.contains("Fixture capture unavailable") == true,
      ui.overlay.cards.allSatisfy({ $0.preview.frame.contains($0.previewMessage.frame) }),
      Array(fixture.requests.dropFirst(requestCount)) == [1]
    else {
      throw UiError(
        "Closed, unresolved and failed previews were not distinguished inside the preview")
    }
    ui.overlay.show(generation: 4, mode: .allWindows, entries: [closed, unresolved], selected: 0)
    guard ui.overlay.previews.refreshTimer == nil else {
      throw UiError("Windowless tiles kept a preview timer alive")
    }
    fixture.failIDs = []
    ui.overlay.show(
      generation: 4, mode: .allWindows, entries: [entries[0], unresolved], selected: 0)
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards[0].preview.image != nil, ui.overlay.cards[0].previewMessage.isHidden
    else {
      throw UiError("Reopened window retained its closed marker")
    }
    let reset = try JSONDecoder().decode(
      Message.self, from: Data(#"{"command":"resetpreviews"}"#.utf8))
    let previousImage = ui.overlay.cards[0].preview.image
    let previousGeneration = ui.overlay.previews.generation
    let previousSession = ui.overlay.sessionGeneration
    let previousClears = fixture.clears
    fixture.paused = true
    ui.receive(reset)
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    ui.receive(reset)
    guard ui.overlay.visible, ui.overlay.sessionGeneration == previousSession,
      ui.overlay.previews.generation != previousGeneration, fixture.clears == previousClears + 2,
      ui.overlay.cards[0].preview.image === previousImage
    else {
      throw UiError("Workspace recovery failed to retire capture state or disturbed the overlay")
    }
    fixture.pauseOnNextRequest = true
    fixture.paused = false
    try await waitUntil { fixture.paused }
    guard ui.overlay.cards[0].preview.image === previousImage else {
      throw UiError("A pre-recovery capture replaced a valid preview")
    }
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards[0].preview.image != nil,
      ui.overlay.cards[0].preview.image !== previousImage,
      fixture.maximumActive == 1
    else {
      throw UiError("Workspace recovery did not refresh previews serially")
    }
    ui.overlay.hide()
  }

  func testHiddenPreparation() async throws {
    let capture = FixtureCapture()
    var output: [Data] = []
    let ui = SwitcherUI(capture: capture, responseOutput: { output.append($0) })
    defer { ui.overlay.hide() }
    let entries = (1...2).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.receive(.prepare(mode: .allWindows, selected: 0, entries: entries, generation: 1))
    ui.receive(.prepare(mode: .allWindows, selected: 1, entries: entries, generation: 1))
    await Task.yield()
    guard !ui.overlay.visible, !ui.overlay.panel.isVisible, capture.requests.isEmpty,
      output.count == 1,
      ui.overlay.selectedIndex == 1,
      let layout = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any],
      layout["command"] as? String == "layout", layout["generation"] as? Int == 1
    else {
      throw UiError("Preparing the grid showed the overlay, captured, or lost layout feedback")
    }
    ui.receive(.hide)
    await Task.yield()
    guard !ui.overlay.panel.isVisible, capture.requests.isEmpty else {
      throw UiError("A quick release displayed or captured the hidden grid")
    }
    ui.receive(.prepare(mode: .allWindows, selected: 1, entries: entries, generation: 2))
    ui.receive(.show(mode: .allWindows, selected: 1, entries: entries, generation: 2))
    guard ui.overlay.visible, ui.overlay.panel.isVisible, ui.overlay.selectedIndex == 1 else {
      throw UiError("Delayed presentation lost the prepared selection")
    }
    try await waitUntil { !capture.requests.isEmpty }
    ui.receive(.prepare(mode: .appWindows, selected: 0, entries: entries, generation: 3))
    ui.receive(.select(generation: 2, selected: 1))
    guard ui.overlay.presentation == .prepared, !ui.overlay.panel.isVisible,
      ui.overlay.sessionGeneration == 3, ui.overlay.selectedIndex == 0,
      ui.overlay.previews.pending.isEmpty
    else { throw UiError("A replacement preparation inherited the visible session") }
  }
}

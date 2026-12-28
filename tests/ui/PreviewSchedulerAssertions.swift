import AppKit

extension SwitcherUI {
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
  }

  func testPreviewScheduling() async throws {
    let fixture = FixtureCapture()
    let ui = SwitcherUI(capture: fixture)
    let entries = (1...3).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    let images = try await ui.testCapturedGrid(entries: entries)
    guard images.count == 3, Set(fixture.requests) == Set([1, 2, 3]), fixture.maximumActive == 1
    else {
      throw UiError("Unselected tiles were not captured serially")
    }
    fixture.paused = true
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 0)
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    ui.overlay.show(generation: 1, mode: .allWindows, entries: entries, selected: 2)
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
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
    ui.overlay.hide()
    fixture.paused = true
    ui.overlay.show(generation: 2, mode: .allWindows, entries: entries, selected: 1)
    try await waitUntil { ui.overlay.previews.inFlight != nil }
    ui.overlay.hide()
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards.allSatisfy({ $0.preview.image == nil }),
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
    fixture.paused = false
    try await waitUntil { !ui.overlay.previews.capturing }
    guard ui.overlay.cards[0].preview.image === previousImage else {
      throw UiError("A pre-recovery capture replaced a valid preview")
    }
    ui.overlay.previews.requestPreviews()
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

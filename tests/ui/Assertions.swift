import AppKit
import CoreGraphics
import CoreMedia
import Foundation
import ImageIO
import ScreenCaptureKit
import ServiceManagement
import VideoToolbox

private final class FaviconClock: @unchecked Sendable {
  private let lock = NSLock()
  private var time: TimeInterval = 0

  func now() -> TimeInterval { lock.withLock { time } }
  func advance(_ seconds: TimeInterval) { lock.withLock { time += seconds } }
}

extension FaviconImages {
  static func testCacheRecovery(_ data: Data) async throws {
    let clock = FaviconClock()
    let images = FaviconImages(now: { clock.now() })
    let favicon = Favicon(
      pid: 1, windowID: 1, pageID: 1, data: data, status: "Safari page favicon")
    let first = try await images.image(for: favicon)
    clock.advance(31)
    guard try await images.image(for: favicon) === first else {
      throw UiError("Unchanged favicon bytes were unnecessarily decoded again")
    }
    let missing = Favicon(
      pid: 1, windowID: 1, pageID: 1, data: nil, status: "Cache file unavailable")
    var failed = false
    do { _ = try await images.image(for: missing) } catch { failed = true }
    guard failed, await images.previousImage(for: 1) === first else {
      throw UiError("Previous favicon was lost after a cache-file read failure")
    }
    guard await images.previousImage(for: 2) == nil else {
      throw UiError("A different page inherited the previous favicon")
    }
    let malformed = Favicon(
      pid: 1, windowID: 1, pageID: 1, data: Data([1, 2, 3]), status: "Updated favicon")
    failed = false
    do { _ = try await images.image(for: malformed) } catch { failed = true }
    guard failed, await images.previousImage(for: 1) === first else {
      throw UiError("Malformed refresh replaced a valid favicon")
    }
    let updated = NSMutableData()
    guard
      let cropped = first.cropping(
        to: CGRect(
          x: 0, y: 0, width: max(1, first.width / 2), height: first.height)),
      let destination = CGImageDestinationCreateWithData(updated, "public.png" as CFString, 1, nil)
    else { throw UiError("Cannot construct refreshed favicon fixture") }
    CGImageDestinationAddImage(destination, cropped, nil)
    guard CGImageDestinationFinalize(destination) else {
      throw UiError("Cannot encode refreshed favicon fixture")
    }
    let recovered = try await images.image(
      for: Favicon(
        pid: 1, windowID: 1, pageID: 1, data: updated as Data, status: "Updated favicon"))
    guard recovered !== first, await images.previousImage(for: 1) === recovered else {
      throw UiError("Changed favicon bytes were not decoded")
    }

    let bounded = FaviconImages(now: { clock.now() })
    for id in UInt64(1)...128 {
      clock.advance(1)
      _ = try await bounded.image(
        for: Favicon(
          pid: 1, windowID: 1, pageID: id, data: data, status: "Fixture"))
    }
    clock.advance(1)
    _ = await bounded.previousImage(for: 1)
    clock.advance(1)
    _ = try await bounded.image(
      for: Favicon(
        pid: 1, windowID: 1, pageID: 129, data: data, status: "Fixture"))
    guard await bounded.previousImage(for: 1) != nil,
      await bounded.previousImage(for: 2) == nil,
      await bounded.previousImage(for: 3) != nil,
      await bounded.previousImage(for: 129) != nil
    else { throw UiError("Favicon eviction discarded recently used or unrelated cached images") }
  }

  static func testRepresentations() throws {
    let data = NSMutableData()
    guard
      let destination = CGImageDestinationCreateWithData(data, "public.tiff" as CFString, 2, nil)
    else { throw UiError("Cannot create multi-resolution favicon fixture") }
    for side in [16, 64] {
      guard
        let context = CGContext(
          data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: side * 4,
          space: CGColorSpaceCreateDeviceRGB(),
          bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
        let image = context.makeImage()
      else { throw UiError("Cannot create favicon representation") }
      CGImageDestinationAddImage(destination, image, nil)
    }
    guard CGImageDestinationFinalize(destination) else {
      throw UiError("Cannot encode multi-resolution favicon fixture")
    }
    let decoded = try decode(data as Data)
    guard decoded.width == 64, decoded.height == 64 else {
      throw UiError("Favicon decoder did not select the highest-resolution image")
    }
  }
}

extension WindowCard {
  static func testFaviconRecovery(_ data: Data) async throws {
    let entry = Entry(
      pid: getpid(), windowID: 1, title: "Fixture", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    let images = FaviconImages()
    let card = WindowCard(entry: entry)
    var retries = 0
    card.onFaviconRetry = { retries += 1 }
    func wait(_ condition: () -> Bool) async throws {
      let deadline = ProcessInfo.processInfo.systemUptime + 3
      while !condition() {
        guard ProcessInfo.processInfo.systemUptime < deadline else {
          throw UiError("Favicon card did not complete its refresh")
        }
        try await Task.sleep(for: .milliseconds(5))
      }
    }
    let initial = Favicon(
      pid: entry.pid, windowID: 1, pageID: 1, data: data, status: "Page icon")
    card.favicon(initial, images: images, now: 0)
    try await wait { !card.browserBadge.isHidden }
    let previous = card.icon.image
    let missing = Favicon(
      pid: entry.pid, windowID: 1, pageID: 1, data: Data([1, 2, 3]), status: "Updated icon")
    card.favicon(missing, images: images, now: 1)
    guard card.icon.image === previous else {
      throw UiError("Refresh cleared the existing favicon")
    }
    try await wait { retries == 1 }
    guard card.icon.image === previous, card.icon.toolTip?.contains("Previous favicon") == true
    else {
      throw UiError("Failed refresh did not retain and label the previous favicon")
    }
    card.favicon(missing, images: images, now: 1.1)
    card.favicon(missing, images: images, now: 1.5)
    try await wait { retries == 2 }
    card.favicon(
      Favicon(
        pid: entry.pid, windowID: 1, pageID: 1, data: data, status: "Updated icon"),
      images: images, now: 2)
    try await wait { card.icon.toolTip == "Updated icon" }
    guard retries == 2, !card.browserBadge.isHidden else {
      throw UiError("Favicon decode failure was not retried and recovered")
    }

    let cacheMiss = Favicon(
      pid: entry.pid, windowID: 1, pageID: 1, data: nil,
      status: "Cache temporarily missing")
    let reopened = WindowCard(entry: entry)
    var reopenedRetries = 0
    reopened.onFaviconRetry = { reopenedRetries += 1 }
    reopened.favicon(cacheMiss, images: images)
    try await wait { !reopened.browserBadge.isHidden }
    guard reopenedRetries == 0,
      reopened.icon.toolTip == "Previous favicon; Cache temporarily missing"
    else { throw UiError("Reopened overlay lost a cached icon during a lookup failure") }

    let changed = Favicon(
      pid: entry.pid, windowID: 1, pageID: 2, data: nil, status: "New page has no icon")
    reopened.favicon(changed, images: images)
    guard reopened.browserBadge.isHidden, reopened.icon.image === reopened.appIcon else {
      throw UiError("Page change retained the old page's favicon")
    }
    try await Task.sleep(for: .milliseconds(20))
    guard reopened.browserBadge.isHidden, reopenedRetries == 0,
      reopened.icon.toolTip == changed.status
    else { throw UiError("A cache miss requested a duplicate retry or restored a stale icon") }
    reopened.favicon(initial, images: images)
    reopened.clearFavicon()
    try await Task.sleep(for: .milliseconds(20))
    guard reopened.browserBadge.isHidden, reopenedRetries == 0 else {
      throw UiError("Cancelled favicon task changed a retired card")
    }
    card.clearFavicon()
  }

  func testFavicon(_ image: CGImage) throws {
    frame = NSRect(x: 0, y: 0, width: 200, height: 180)
    showFavicon(image)
    guard !browserBadge.isHidden, icon.image !== appIcon else {
      throw UiError("Favicon did not replace the icon with a browser badge")
    }
    for crop in [
      CGRect(x: 0, y: 0, width: image.width, height: max(1, image.height / 2)),
      CGRect(x: 0, y: 0, width: max(1, image.width / 2), height: image.height),
    ] {
      guard let nonSquare = image.cropping(to: crop) else {
        throw UiError("Cannot create non-square favicon fixture")
      }
      showFavicon(nonSquare)
      layoutSubtreeIfNeeded()
      guard let size = icon.image?.size,
        abs(size.width / size.height - CGFloat(nonSquare.width) / CGFloat(nonSquare.height))
          < 0.001,
        max(size.width, size.height) < Self.iconSide,
        size.width <= CGFloat(nonSquare.width), size.height <= CGFloat(nonSquare.height),
        browserBadge.frame.width <= min(size.width, size.height) / 2,
        icon.imageScaling == .scaleProportionallyDown
      else { throw UiError("Favicon was stretched or lost its inset") }
    }
    favicon(
      Favicon(
        pid: entry.pid, windowID: 42, pageID: nil, data: nil, status: "No cached favicon"
      ),
      images: FaviconImages())
    guard browserBadge.isHidden, icon.image === appIcon, icon.toolTip == "No cached favicon",
      icon.imageScaling == .scaleProportionallyUpOrDown
    else {
      throw UiError("Missing favicon left a stale page icon")
    }
  }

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
  }
}

extension SwitcherUI {
  func testInlineFavicons(_ data: Data) async throws {
    let ui = SwitcherUI(capture: FixtureCapture())
    defer { ui.hide() }
    let entries = (1...2).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    try ui.receive(.prepare(mode: .allWindows, selected: 0, entries: entries, generation: 1))
    let icons = entries.map {
      Favicon(
        pid: $0.pid, windowID: $0.windowID!, pageID: UInt64($0.windowID!), data: data,
        status: "Firefox page favicon")
    }
    for icon in icons {
      try ui.receive(.favicons(generation: 1, icons: [icon]))
    }
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    while ui.cards.contains(where: { $0.browserBadge.isHidden }) {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Chunked inline favicons were not displayed")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    let firstIcon = ui.cards[0].icon.image
    ui.render(mode: .allWindows, entries: entries.reversed(), selected: 1)
    let miss = Favicon(
      pid: getpid(), windowID: 1, pageID: nil, data: nil, status: "Unavailable")
    try ui.receive(.favicons(generation: 2, icons: [miss]))
    guard ui.cards[1].icon.image === firstIcon else { throw UiError("Stale favicon accepted") }
    try ui.receive(.favicons(generation: 1, icons: [miss]))
    guard ui.cards[1].browserBadge.isHidden, !ui.cards[0].browserBadge.isHidden else {
      throw UiError("Favicon delivery did not follow the reordered window")
    }
    ui.render(mode: .allWindows, entries: [entries[1]], selected: 0)
    try ui.receive(.favicons(generation: 1, icons: [icons[0]]))
    ui.render(mode: .allWindows, entries: entries, selected: 0)
    try await Task.sleep(for: .milliseconds(20))
    guard ui.cards[0].browserBadge.isHidden, !ui.cards[1].browserBadge.isHidden else {
      throw UiError("A removed window's favicon was replayed after reinsertion")
    }
    ui.hide()
    try ui.receive(.favicons(generation: 1, icons: icons))
    ui.sessionGeneration = 2
    ui.render(mode: .allWindows, entries: entries, selected: 0)
    try await Task.sleep(for: .milliseconds(20))
    guard ui.cards.allSatisfy({ $0.browserBadge.isHidden }) else {
      throw UiError("Hidden or retired favicon results leaked into a new session")
    }
  }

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
    guard let menu = ui.status.menu else { throw UiError("Menu missing") }
    guard
      menu.item(withTitle: "Allow control of this Mac...")?.toolTip
        == "Turn on tiny-switcher under \(SwitcherUI.controlSettingsName)."
    else { throw UiError("Control permission does not name its settings page") }
    for (title, expected) in [
      ("Allow control of this Mac...", "REQUEST_ACCESSIBILITY\n"),
      ("Input Monitoring settings...", "REQUEST_INPUT_MONITORING\n"),
      ("Browser favicons: Full Disk Access...", "REQUEST_FAVICON_ACCESS\n"),
    ] {
      guard let item = menu.item(withTitle: title) else { throw UiError("Missing permission menu") }
      item.isHidden = false
      menu.performActionForItem(at: menu.index(of: item))
      guard output.last == Data(expected.utf8) else {
        throw UiError("Permission request bypassed shared output")
      }
      fail = true
      let count = output.count
      let opened = settings.count
      menu.performActionForItem(at: menu.index(of: item))
      guard output.count == count, settings.count == opened,
        ui.notice.toolTip?.contains("Fixture broken pipe") == true
      else { throw UiError("Failed permission output was presented as success") }
      fail = false
    }
    guard ui.send(.quit), output.last == Data("QUIT\n".utf8) else {
      throw UiError("Quit response did not use shared output")
    }
    let broken = SwitcherUI(
      capture: FixtureCapture(), responseOutput: { _ in throw UiError("Fixture broken pipe") })
    broken.applicationDidFinishLaunching(notification)
    guard broken.notice.toolTip?.contains("Fixture broken pipe") == true else {
      throw UiError("Failed readiness write was not reported")
    }
    let pipe = Pipe()
    try pipe.fileHandleForReading.close()
    let closed = SwitcherUI(
      capture: FixtureCapture(),
      responseOutput: { try pipe.fileHandleForWriting.write(contentsOf: $0) })
    guard !closed.send(.quit), closed.notice.toolTip?.contains("Cannot send UI response") == true
    else { throw UiError("Broken output pipe was not surfaced") }
    try pipe.fileHandleForWriting.close()
  }

  func testIncrementalCards() async throws {
    let fixture = FixtureCapture()
    var output: [Data] = []
    let ui = SwitcherUI(capture: fixture, responseOutput: { output.append($0) })
    defer { ui.hide() }
    let entries = (1...3).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.sessionGeneration = 1
    ui.render(mode: .allWindows, entries: Array(entries.prefix(2)), selected: 0)
    let first = ui.cards[0]
    let second = ui.cards[1]
    let image = try await fixture.image(pid: getpid(), id: 1, fullscreen: nil)
    first.preview.image = NSImage(cgImage: image, size: .zero)
    first.showFavicon(image)
    let preview = first.preview.image
    let icon = first.icon.image
    let clears = fixture.clears
    let renamed = Entry(
      pid: getpid(), windowID: 1, title: "Renamed", appName: "Test",
      minimized: true, closed: false, fullscreen: nil)
    ui.render(mode: .allWindows, entries: [entries[1], renamed, entries[2]], selected: 1)
    guard ui.cards[0] === second, ui.cards[1] === first,
      first.preview.image === preview, first.icon.image === icon, !first.browserBadge.isHidden,
      first.title.stringValue == "Test: Renamed", first.stateBadge.toolTip == "Minimized",
      fixture.clears == clears
    else { throw UiError("Metadata updates or insertion discarded retained cards and images") }
    ui.visible = true
    first.closeButton.performClick(nil)
    guard output.count == 1 else { throw UiError("Updated card lost its mouse action") }
    fixture.paused = true
    ui.selectedIndex = 1
    ui.requestPreviews()
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    while ui.inFlight == nil {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Capture did not start")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    guard ui.inFlight === first else { throw UiError("Selected updated card was not captured") }
    ui.render(mode: .allWindows, entries: [entries[1], entries[0], entries[2]], selected: 1)
    fixture.paused = false
    while ui.capturing {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Metadata-retired capture did not finish")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    guard first.preview.image === preview, first.stateBadge.isHidden else {
      throw UiError("A pre-update capture replaced the retained preview or left a stale badge")
    }
    fixture.paused = true
    ui.requestPreviews()
    while ui.inFlight == nil {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Updated card did not retry capture")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    ui.render(mode: .allWindows, entries: [entries[1], entries[2]], selected: 0)
    first.closeButton.performClick(nil)
    guard output.count == 1, first.preview.image == nil, first.icon.image === first.appIcon else {
      throw UiError("Retired card retained images or emitted an action")
    }
    fixture.paused = false
    while ui.capturing {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Retired capture did not finish")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    guard first.preview.image == nil, ui.cards[0] === second else {
      throw UiError("Retired capture repopulated a removed card")
    }
    ui.render(mode: .allWindows, entries: entries, selected: 0)
    guard ui.cards[0] !== first, ui.cards[1] === second else {
      throw UiError("Reinserted window reused a retired card")
    }
    first.closeButton.performClick(nil)
    guard output.count == 1 else { throw UiError("Retired identity selected its replacement") }
  }

  func testProjectPage() throws {
    var opened: [URL] = []
    var succeeds = true
    let ui = SwitcherUI(
      capture: FixtureCapture(),
      openURL: { url in
        opened.append(url)
        return succeeds
      })
    guard let menu = ui.status.menu,
      let item = menu.item(withTitle: "Project on GitHub..."), item.isEnabled
    else { throw UiError("Project page is not available in the menu") }
    menu.performActionForItem(at: menu.index(of: item))
    guard opened.map(\.absoluteString) == ["https://github.com/alonbl/tiny-switcher"] else {
      throw UiError("Project menu action did not open the repository URL")
    }
    succeeds = false
    menu.performActionForItem(at: menu.index(of: item))
    guard ui.notice.toolTip == "Cannot open the GitHub project page." else {
      throw UiError("Project page failure was not reported")
    }
  }

  func testStatusTooltipLifecycle() throws {
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { _ in })
    defer { ui.hide() }
    guard let button = ui.status.button else {
      throw UiError("Menu-bar button is missing")
    }
    let entry = Entry(
      pid: getpid(), windowID: 1, title: "Fixture", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    let message = "Fixture focus confirmation failed"
    for generation: UInt64 in 1...2 {
      for command in [
        Message.prepare(mode: .allWindows, selected: 0, entries: [entry], generation: generation),
        .show(mode: .allWindows, selected: 0, entries: [entry], generation: generation),
      ] {
        try ui.receive(command)
        guard button.toolTip == nil, ui.notice.isHidden else {
          throw UiError("Preparing or showing the switcher armed a menu-bar tooltip")
        }
      }
      for command in [Message.notice(message), .error(message)] {
        try ui.receive(command)
        guard button.toolTip == nil, !ui.notice.isHidden,
          ui.notice.title == message, ui.notice.toolTip == message
        else {
          throw UiError("Notice created a menu-bar tooltip or lost its menu message")
        }
      }
      guard !ui.panel.isVisible else { throw UiError("Error left the overlay visible") }
      try ui.receive(.hide)
      guard button.toolTip == nil, ui.notice.isHidden,
        button.accessibilityLabel() == "tiny-switcher"
      else {
        throw UiError("Dismissal armed a tooltip or lost the accessible menu-bar name")
      }
    }
  }

  func testCopyVersionInformation() async throws {
    let pasteboard = NSPasteboard.withUniqueName()
    defer { pasteboard.releaseGlobally() }
    guard pasteboard.setString("<p>Previous clipboard contents</p>", forType: .html) else {
      throw UiError("Cannot prepare the version clipboard fixture")
    }
    let ui = SwitcherUI(capture: FixtureCapture(), pasteboard: pasteboard)
    guard let menu = ui.status.menu,
      let item = menu.item(withTitle: ui.versionDescription), item.isEnabled,
      item.image != nil, menu.item(withTitle: "Copy Version Information") == nil,
      ui.notice.isHidden
    else { throw UiError("Version row is not the copy action with an inline icon") }
    menu.performActionForItem(at: menu.index(of: item))
    guard pasteboard.string(forType: .string) == menu.items.first?.title,
      pasteboard.string(forType: .html) == nil,
      ui.notice.toolTip == "Version information copied.", !ui.notice.isHidden
    else { throw UiError("Menu action did not copy the displayed version as plain text") }
    guard let firstDismissal = ui.noticeDismissalTask else {
      throw UiError("Copy confirmation has no timeout")
    }
    menu.performActionForItem(at: menu.index(of: item))
    await firstDismissal.value
    guard !ui.notice.isHidden, let dismissal = ui.noticeDismissalTask else {
      throw UiError("An earlier copy timeout cleared a newer confirmation")
    }
    await dismissal.value
    guard ui.notice.isHidden, ui.notice.toolTip == nil,
      ui.status.button?.toolTip == nil,
      pasteboard.string(forType: .string) == ui.versionDescription
    else { throw UiError("Copy confirmation did not expire or cleared the copied text") }
    menu.performActionForItem(at: menu.index(of: item))
    guard let retiredDismissal = ui.noticeDismissalTask else {
      throw UiError("Repeated copy confirmation has no timeout")
    }
    ui.showNotice("Fixture permission notice")
    await retiredDismissal.value
    guard !ui.notice.isHidden, ui.notice.toolTip == "Fixture permission notice" else {
      throw UiError("Copy timeout cleared a newer permission notice")
    }
    ui.hide()
  }

  func testPermissionMenu() throws {
    guard inputPermission.isHidden else {
      throw UiError("Input Monitoring is shown before the core reports it is required")
    }
    for required in [false, true, false, true] {
      let data = Data(
        "{\"command\":\"permissions\",\"input_monitoring_required\":\(required)}".utf8)
      try receive(JSONDecoder().decode(Message.self, from: data))
      hide()
      guard inputPermission.isHidden == !required, !panel.isVisible else {
        throw UiError("Permission update did not preserve conditional menu visibility")
      }
    }
    do {
      _ = try JSONDecoder().decode(
        Message.self, from: Data(#"{"command":"permissions"}"#.utf8))
      throw UiError("Missing permission state accepted")
    } catch DecodingError.keyNotFound {
    }
  }

  func testLayout() throws {
    let entries = (0..<40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0 + 1), title: "Window \($0) - Test", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    render(mode: .appWindows, entries: entries, selected: 39)
    guard scroll.documentVisibleRect.contains(cards[39].frame),
      rows.subviews.count == 40, !panel.canBecomeKey, panelMessage.isHidden,
      scroll.frame == panel.contentView?.bounds.insetBy(dx: 16, dy: 16)
    else {
      throw UiError("Selected row is not visible or panel steals keyboard focus")
    }
    panel.orderFrontRegardless()
    try cards[39].testIconOverlayLayout()
    showError("Fixture permission notice")
    guard !panel.isVisible, notice.toolTip == "Fixture permission notice" else {
      throw UiError("Permission/error notice left the switcher overlay visible")
    }
  }

  func testClosePreservesScrollPosition() throws {
    var output: [Data] = []
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { output.append($0) })
    defer { ui.hide() }
    var entries = (1...40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Window \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.sessionGeneration = 1
    ui.render(mode: .allWindows, entries: entries, selected: 0)
    ui.visible = true
    ui.rows.scrollToVisible(ui.cards[25].frame)
    let origin = ui.scroll.documentVisibleRect.origin
    guard origin.y > 0 else { throw UiError("Fixture did not scroll away from the first row") }
    ui.cards[25].closeButton.performClick(nil)
    guard output.count == 1 else { throw UiError("Scrolled close did not send its action") }
    entries.remove(at: 25)
    ui.render(mode: .allWindows, entries: entries, selected: 0)
    guard ui.scroll.documentVisibleRect.origin == origin else {
      throw UiError("Closing an unselected window jumped back to the keyboard selection")
    }
    entries.removeFirst()
    ui.render(mode: .allWindows, entries: entries, selected: 0)
    guard ui.scroll.documentVisibleRect.origin == origin else {
      throw UiError("Replacing a closed selection moved the scrolled viewport")
    }
    ui.render(mode: .allWindows, entries: entries, selected: entries.count - 1)
    guard ui.scroll.documentVisibleRect.contains(ui.cards.last!.frame) else {
      throw UiError("Keyboard navigation did not reveal the new selection")
    }
    let lastRow = ui.cards.last!.frame.minY
    let remaining = ui.cards.firstIndex { $0.frame.minY == lastRow }!
    while entries.count > remaining {
      let bottom = ui.scroll.documentVisibleRect.minY
      entries.removeLast()
      ui.render(mode: .allWindows, entries: entries, selected: entries.count - 1)
      let expected = min(bottom, max(0, ui.rows.bounds.height - ui.scroll.contentSize.height))
      guard abs(ui.scroll.documentVisibleRect.minY - expected) < 0.5 else {
        throw UiError("Closing the selected last window did not preserve a valid scroll position")
      }
    }
    ui.sessionGeneration = 2
    ui.render(mode: .allWindows, entries: entries, selected: 0)
    guard ui.scroll.documentVisibleRect.contains(ui.cards[0].frame) else {
      throw UiError("A new switching session did not reveal its initial selection")
    }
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
    ui.show(mode: .allWindows, entries: entries, selected: 0)
    try await waitUntil { ui.inFlight != nil }
    ui.show(mode: .allWindows, entries: entries, selected: 2)
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards.allSatisfy({ $0.preview.image != nil }) else {
      throw UiError("Changing selection discarded other tiles' captures")
    }
    let previousImages = ui.cards.map(\.preview.image)
    fixture.paused = true
    fixture.failIDs = [2]
    for card in ui.cards { card.lastAttempt = nil }
    ui.requestPreviews()
    try await waitUntil { ui.inFlight != nil }
    guard
      zip(ui.cards, previousImages).allSatisfy({
        $0.preview.image === $1 && $0.previewMessage.isHidden
      })
    else {
      throw UiError("Refreshing disturbed an existing preview")
    }
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards[1].preview.image === previousImages[1],
      ui.cards[1].previewMessage.stringValue == "Previous capture\nFixture capture unavailable"
    else {
      throw UiError("A refresh failure discarded the previous image or hid its error")
    }
    fixture.paused = true
    fixture.failIDs = []
    for card in ui.cards { card.lastAttempt = nil }
    ui.selectedIndex = 1
    ui.requestPreviews()
    try await waitUntil { ui.inFlight != nil }
    guard ui.cards[1].preview.image === previousImages[1],
      ui.cards[1].previewMessage.stringValue == "Previous capture\nFixture capture unavailable"
    else {
      throw UiError("Retrying a failed refresh toggled its existing preview message")
    }
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards.allSatisfy({ $0.previewMessage.isHidden && $0.lastError == nil }) else {
      throw UiError("Successful refresh retained an obsolete error")
    }
    ui.hide()
    fixture.paused = true
    ui.show(mode: .allWindows, entries: entries, selected: 1)
    try await waitUntil { ui.inFlight != nil }
    ui.hide()
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards.allSatisfy({ $0.preview.image == nil }), ui.pending.isEmpty, !ui.capturing else {
      throw UiError("A retired capture repopulated the hidden grid")
    }
    fixture.failIDs = [2]
    ui.show(mode: .allWindows, entries: entries, selected: 1)
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image != nil, ui.cards[2].preview.image != nil,
      ui.cards[1].preview.image == nil, ui.cards[1].lastError != nil
    else {
      throw UiError("One failed capture blocked or misrepresented other tiles")
    }
    ui.hide()

    let closed = Entry(
      pid: getpid(), windowID: nil, title: "Closed app", appName: "Test",
      minimized: false, closed: true, fullscreen: nil)
    let unresolved = Entry(
      pid: getpid() + 1, windowID: nil, title: "Unresolved app", appName: "Test",
      minimized: false, closed: false, fullscreen: nil)
    fixture.failIDs = [1]
    let requestCount = fixture.requests.count
    ui.show(mode: .allWindows, entries: [closed, unresolved, entries[0]], selected: 0)
    try await waitUntil { !ui.capturing }
    for card in ui.cards { card.layoutSubtreeIfNeeded() }
    guard ui.cards[0].previewMessage.stringValue == "[Closed]",
      ui.cards[1].previewMessage.stringValue == "[Application]",
      ui.cards[2].previewMessage.stringValue == "Preview unavailable\nFixture capture unavailable",
      ui.cards[2].previewMessage.toolTip?.contains("Fixture capture unavailable") == true,
      ui.cards.allSatisfy({ $0.preview.frame.contains($0.previewMessage.frame) }),
      Array(fixture.requests.dropFirst(requestCount)) == [1]
    else {
      throw UiError(
        "Closed, unresolved and failed previews were not distinguished inside the preview")
    }
    ui.show(mode: .allWindows, entries: [closed, unresolved], selected: 0)
    fixture.failIDs = []
    ui.show(mode: .allWindows, entries: [entries[0], unresolved], selected: 0)
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image != nil, ui.cards[0].previewMessage.isHidden else {
      throw UiError("Reopened window retained its closed marker")
    }
    let reset = try JSONDecoder().decode(
      Message.self, from: Data(#"{"command":"resetpreviews"}"#.utf8))
    let previousImage = ui.cards[0].preview.image
    let previousGeneration = ui.generation
    let previousSession = ui.sessionGeneration
    let previousClears = fixture.clears
    fixture.paused = true
    try ui.receive(reset)
    try await waitUntil { ui.inFlight != nil }
    try ui.receive(reset)
    guard ui.visible, ui.sessionGeneration == previousSession,
      ui.generation != previousGeneration, fixture.clears == previousClears + 2,
      ui.cards[0].preview.image === previousImage
    else {
      throw UiError("Workspace recovery failed to retire capture state or disturbed the overlay")
    }
    fixture.paused = false
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image === previousImage else {
      throw UiError("A pre-recovery capture replaced a valid preview")
    }
    ui.requestPreviews()
    try await waitUntil { !ui.capturing }
    guard ui.cards[0].preview.image != nil, ui.cards[0].preview.image !== previousImage,
      fixture.maximumActive == 1
    else {
      throw UiError("Workspace recovery did not refresh previews serially")
    }
    ui.hide()
  }

  func testPreviewPermissionRequest() async throws {
    let fixture = FixtureCapture()
    fixture.allowed = false
    var settings: [URL] = []
    var openedBeforeRequestCompleted = false
    let ui = SwitcherUI(
      capture: fixture,
      openURL: { url in
        openedBeforeRequestCompleted =
          openedBeforeRequestCompleted || !fixture.accessRequestCompleted
        settings.append(url)
        return true
      })
    ui.enablePreviews()
    ui.enablePreviews()
    await ui.previewPermissionTask?.value
    guard fixture.accessRequests == 1, settings.count == 1,
      settings[0].query == "Privacy_ScreenCapture", !openedBeforeRequestCompleted,
      ui.notice.toolTip?.contains("then restart") == true
    else { throw UiError("Preview settings opened before a single completed access request") }

    fixture.accessRequestFails = true
    ui.enablePreviews()
    await ui.previewPermissionTask?.value
    guard settings.count == 2, !openedBeforeRequestCompleted,
      ui.notice.toolTip?.contains("Fixture Screen Recording denied") == true
    else { throw UiError("Denied preview access was hidden or prevented opening settings") }

    fixture.accessRequestFails = false
    fixture.allowed = true
    ui.enablePreviews()
    await ui.previewPermissionTask?.value
    guard settings.count == 3, fixture.requests.isEmpty,
      ui.notice.toolTip == "Screen Recording access is available."
    else { throw UiError("Preview permission setup captured content or misreported access") }
  }

  func testLoginItem() throws {
    let fixture = FixtureLoginItem()
    try fixture.disable()
    let ui = SwitcherUI(capture: FixtureCapture(), loginItem: fixture)
    guard fixture.registrations == 0, fixture.removals == 0,
      ui.launchAtLogin.state == .off, ui.loginSettings.isHidden
    else { throw UiError("Launch at login was changed without opting in") }
    ui.toggleLaunchAtLogin()
    guard fixture.registrations == 1, ui.launchAtLogin.state == .on,
      ui.loginSettings.isHidden
    else {
      throw UiError("Opting in did not enable launch at login")
    }
    fixture.fail = true
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .on,
      ui.notice.toolTip?.contains("Fixture login-item error") == true
    else { throw UiError("Failed unregistration was presented as success") }
    fixture.fail = false
    ui.toggleLaunchAtLogin()
    guard fixture.removals == 1, ui.launchAtLogin.state == .off else {
      throw UiError("Opting out did not disable launch at login")
    }
    fixture.registrationStatus = .requiresApproval
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .mixed, fixture.settingsOpened == 1,
      !ui.loginSettings.isHidden
    else {
      throw UiError("Pending approval was presented as enabled")
    }
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .off, fixture.removals == 2,
      ui.loginSettings.isHidden
    else {
      throw UiError("Pending login registration could not be disabled")
    }
    fixture.fail = true
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .off,
      ui.notice.toolTip?.contains("Fixture login-item error") == true
    else { throw UiError("Failed registration was presented as success") }
    fixture.status = .requiresApproval
    ui.menuWillOpen(NSMenu())
    guard ui.launchAtLogin.state == .mixed, !ui.loginSettings.isHidden else {
      throw UiError("Menu did not expose settings for external pending approval")
    }
    fixture.status = .enabled
    ui.menuWillOpen(NSMenu())
    guard ui.launchAtLogin.state == .on, ui.loginSettings.isHidden else {
      throw UiError("Menu did not reflect an external login-item change")
    }
    fixture.status = .notFound
    ui.menuWillOpen(NSMenu())
    guard ui.launchAtLogin.isEnabled, ui.launchAtLogin.state == .off,
      ui.loginSettings.isHidden
    else {
      throw UiError("Missing login-item registration prevented opting in")
    }
    fixture.fail = false
    fixture.registrationStatus = .enabled
    ui.toggleLaunchAtLogin()
    guard ui.launchAtLogin.state == .on else {
      throw UiError("First login-item registration failed")
    }
    fixture.status = .notFound
    fixture.fail = true
    try fixture.disable()
    guard fixture.removals == 2 else {
      throw UiError("Cleanup tried to unregister a nonexistent login item")
    }
    fixture.status = .enabled
    fixture.fail = false
    fixture.refuseRemoval = true
    do {
      try fixture.disable()
      throw UiError("Unconfirmed login-item removal was accepted")
    } catch let error as UiError
      where error.description == "macOS has not disabled launch at login."
    {}
  }

  func testHiddenPreparation() async throws {
    let capture = FixtureCapture()
    var output: [Data] = []
    let ui = SwitcherUI(capture: capture, responseOutput: { output.append($0) })
    defer { ui.hide() }
    let entries = (1...2).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    try ui.receive(.prepare(mode: .allWindows, selected: 0, entries: entries, generation: 1))
    try ui.receive(.prepare(mode: .allWindows, selected: 1, entries: entries, generation: 1))
    await Task.yield()
    guard !ui.visible, !ui.panel.isVisible, capture.requests.isEmpty, output.count == 1,
      ui.selectedIndex == 1,
      let layout = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any],
      layout["command"] as? String == "layout", layout["generation"] as? Int == 1
    else {
      throw UiError("Preparing the grid showed the overlay, captured, or lost layout feedback")
    }
    try ui.receive(.hide)
    await Task.yield()
    guard !ui.panel.isVisible, capture.requests.isEmpty else {
      throw UiError("A quick release displayed or captured the hidden grid")
    }
    try ui.receive(.prepare(mode: .allWindows, selected: 1, entries: entries, generation: 2))
    try ui.receive(.show(mode: .allWindows, selected: 1, entries: entries, generation: 2))
    guard ui.visible, ui.panel.isVisible, ui.selectedIndex == 1 else {
      throw UiError("Delayed presentation lost the prepared selection")
    }
    try await waitUntil { !capture.requests.isEmpty }
  }

  func testMouseActions() throws {
    var output: [Data] = []
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { output.append($0) })
    let entry = Entry(
      pid: getpid(), windowID: 42, title: "Fixture", appName: "Test", minimized: false,
      closed: false, fullscreen: nil)
    ui.sessionGeneration = 1
    ui.show(mode: .allWindows, entries: [entry], selected: 0)
    output.removeAll()
    defer { ui.hide() }
    let card = ui.cards[0]
    let buttonPoint = card.convert(
      NSPoint(x: card.closeButton.frame.midX, y: card.closeButton.frame.midY), to: card.superview)
    guard card.hitTest(buttonPoint) === card.closeButton, !ui.panel.ignoresMouseEvents else {
      throw UiError("Close button is not independently clickable")
    }
    card.closeButton.performClick(nil)
    guard output.count == 1, ui.panel.isVisible, ui.cards.count == 1 else {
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
        windowNumber: ui.panel.windowNumber, context: nil, eventNumber: 1, clickCount: 1,
        pressure: 1)
    else { throw UiError("Preview body is not clickable") }
    body.mouseDown(with: click)
    guard output.count == 2 else { throw UiError("Preview click did not send exactly one action") }
    let select = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any]
    guard select?["command"] as? String == "select" else {
      throw UiError("Preview click did not select its target")
    }
    ui.hide()
    ui.sessionGeneration = 2
    ui.show(mode: .allWindows, entries: [entry], selected: 0)
    let beforeRetiredClick = output.count
    card.closeButton.performClick(nil)
    guard output.count == beforeRetiredClick else {
      throw UiError("Retired tile sent an action into a new session")
    }
    ui.show(mode: .appWindows, entries: [], selected: 0)
    ui.showNotice("Fixture close refused")
    guard ui.panel.isVisible, ui.cards.isEmpty,
      ui.panelMessage.stringValue == "Fixture close refused", !ui.panelMessage.isHidden
    else { throw UiError("Empty grid or action error dismissed the switcher") }
  }

  func testLayoutReporting() throws {
    var output: [Data] = []
    let ui = SwitcherUI(capture: FixtureCapture(), responseOutput: { output.append($0) })
    defer { ui.hide() }
    let entries = (1...40).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.sessionGeneration = 1
    ui.show(mode: .allWindows, entries: entries, selected: 0)
    guard output.count == 1,
      let layout = try JSONSerialization.jsonObject(with: output[0]) as? [String: Any],
      layout["command"] as? String == "layout", layout["generation"] as? Int == 1,
      layout["columns"] as? Int == ui.cards.prefix(while: { $0.frame.minY == 0 }).count
    else { throw UiError("UI did not report the actual grid columns") }
    let first = ui.cards[0]
    let last = ui.cards[39]
    let untouched = ui.cards[20]
    untouched.needsLayout = true
    let revision = untouched.previewRevision
    ui.show(mode: .allWindows, entries: entries, selected: 39)
    guard output.count == 1, ui.scroll.documentVisibleRect.contains(last.frame),
      first.layer?.borderWidth == 0, last.layer?.borderWidth == 3,
      untouched.needsLayout, untouched.previewRevision == revision
    else {
      throw UiError("Selection update repeated layout feedback or failed to reveal its tile")
    }
    ui.hide()
    ui.sessionGeneration = 2
    ui.show(mode: .allWindows, entries: entries, selected: 0)
    guard output.count == 2, ui.cards[0] !== first,
      ui.scroll.documentVisibleRect.contains(ui.cards[0].frame),
      let layout = try JSONSerialization.jsonObject(with: output[1]) as? [String: Any],
      layout["generation"] as? Int == 2
    else { throw UiError("A new session did not report its layout") }
  }
}

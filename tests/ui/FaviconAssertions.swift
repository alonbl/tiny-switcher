import AppKit
import ImageIO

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
    card.faviconPresentation.onRetry = { if $0 == 1 { retries += 1 } }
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
      pid: entry.pid, windowID: 1, pageID: 1, data: Data(repeating: 0, count: data.count),
      status: "Page icon")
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
    await card.faviconPresentation.task?.value
    guard retries == 1 else { throw UiError("Duplicate payload retried before its deadline") }
    card.favicon(missing, images: images, now: 1.5)
    try await wait { retries == 2 }
    card.favicon(initial, images: images, now: 1.6)
    try await wait { card.icon.toolTip == "Page icon" }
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
    reopened.faviconPresentation.onRetry = { _ in reopenedRetries += 1 }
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
    await reopened.faviconPresentation.task?.value
    guard reopened.browserBadge.isHidden, reopenedRetries == 0,
      reopened.icon.toolTip == changed.status
    else { throw UiError("A cache miss requested a duplicate retry or restored a stale icon") }
    reopened.favicon(initial, images: images)
    let superseded = reopened.faviconPresentation.task
    reopened.favicon(changed, images: images)
    await superseded?.value
    await reopened.faviconPresentation.task?.value
    guard reopened.browserBadge.isHidden, reopened.icon.toolTip == changed.status else {
      throw UiError("An obsolete asynchronous identity check restored a previous page")
    }
    reopened.favicon(initial, images: images)
    let retired = reopened.faviconPresentation.task
    reopened.clearFavicon()
    await retired?.value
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
}

extension SwitcherUI {
  func testInlineFavicons(_ data: Data) async throws {
    let ui = SwitcherUI(capture: FixtureCapture())
    defer { ui.overlay.hide() }
    let entries = (1...2).map {
      Entry(
        pid: getpid(), windowID: UInt32($0), title: "Fixture \($0)", appName: "Test",
        minimized: false, closed: false, fullscreen: nil)
    }
    ui.receive(.prepare(mode: .allWindows, selected: 0, entries: entries, generation: 1))
    let icons = entries.map {
      Favicon(
        pid: $0.pid, windowID: $0.windowID!, pageID: UInt64($0.windowID!), data: data,
        status: "Firefox page favicon")
    }
    let pages = icons.map { PageBinding(pid: $0.pid, windowID: $0.windowID, pageID: $0.pageID) }
    ui.receive(.pages(generation: 1, pages: pages))
    for icon in icons {
      ui.receive(.favicons(generation: 1, icons: [icon]))
    }
    let deadline = ProcessInfo.processInfo.systemUptime + 3
    while ui.overlay.cards.contains(where: { $0.browserBadge.isHidden }) {
      guard ProcessInfo.processInfo.systemUptime < deadline else {
        throw UiError("Chunked inline favicons were not displayed")
      }
      try await Task.sleep(for: .milliseconds(5))
    }
    let firstIcon = ui.overlay.cards[0].icon.image
    ui.overlay.prepare(generation: 1, mode: .allWindows, entries: entries.reversed(), selected: 1)
    let miss = Favicon(
      pid: getpid(), windowID: 1, pageID: nil, data: nil, status: "Unavailable")
    let cleared = PageBinding(pid: getpid(), windowID: 1, pageID: nil)
    ui.receive(.pages(generation: 2, pages: [cleared]))
    ui.receive(.favicons(generation: 1, icons: [miss]))
    guard ui.overlay.cards[1].icon.image === firstIcon else {
      throw UiError("Stale favicon accepted")
    }
    let card = ui.overlay.cards[1]
    let newer = PageBinding(pid: getpid(), windowID: 1, pageID: 3)
    ui.receive(.favicons(generation: 1, icons: [icons[0]]))
    let pending = card.faviconPresentation.task
    ui.receive(.pages(generation: 1, pages: [newer]))
    guard card.browserBadge.isHidden, card.icon.toolTip == nil,
      !ui.overlay.cards[0].browserBadge.isHidden
    else {
      throw UiError("A page binding did not immediately retire the reordered window's icon")
    }
    await pending?.value
    let replacement = Favicon(
      pid: getpid(), windowID: 1, pageID: 3, data: data, status: "New page")
    ui.receive(.favicons(generation: 1, icons: [replacement]))
    await card.faviconPresentation.task?.value
    ui.receive(.favicons(generation: 1, icons: [icons[0]]))
    await card.faviconPresentation.task?.value
    guard !card.browserBadge.isHidden, card.icon.toolTip == replacement.status else {
      throw UiError("A delayed frame replaced the new page's icon")
    }
    ui.receive(.pages(generation: 1, pages: [cleared]))
    ui.receive(.favicons(generation: 1, icons: [miss, replacement]))
    await card.faviconPresentation.task?.value
    guard card.browserBadge.isHidden, card.icon.toolTip == miss.status else {
      throw UiError("An icon for a known page replaced a page-less window's status")
    }
    ui.overlay.prepare(generation: 1, mode: .allWindows, entries: [entries[1]], selected: 0)
    ui.receive(.favicons(generation: 1, icons: [icons[0]]))
    ui.overlay.prepare(generation: 1, mode: .allWindows, entries: entries, selected: 0)
    try await Task.sleep(for: .milliseconds(20))
    guard ui.overlay.cards[0].browserBadge.isHidden, !ui.overlay.cards[1].browserBadge.isHidden
    else {
      throw UiError("A removed window's favicon was replayed after reinsertion")
    }
    ui.overlay.hide()
    ui.receive(.favicons(generation: 1, icons: icons))
    ui.overlay.prepare(generation: 2, mode: .allWindows, entries: entries, selected: 0)
    try await Task.sleep(for: .milliseconds(20))
    guard ui.overlay.cards.allSatisfy({ $0.browserBadge.isHidden }) else {
      throw UiError("Hidden or retired favicon results leaked into a new session")
    }
  }
}

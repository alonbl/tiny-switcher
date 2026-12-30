import AppKit

@MainActor
final class OverlayMetrics {
  static let output: ((String) -> Void)? =
    ProcessInfo.processInfo.environment["TINY_SWITCHER_PERF"] == "1" ? { log($0) } : nil

  private let start: UInt64

  init(shortcutNS: UInt64?) {
    let now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
    start = min(shortcutNS ?? now, now)
  }
  private var presentation: Int?
  private var selectedPreview: Int?
  private var captures = 0
  private var failures = 0
  private var captureDuration: TimeInterval = 0
  private var peakImages = 0
  var inventoryReloads = 0

  private var elapsedMS: Int { Int((clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start) / 1_000_000) }

  func presented() {
    if presentation == nil { presentation = elapsedMS }
  }

  func previewDisplayed(selected: Bool, visible: Set<WindowCard>) {
    if selected, selectedPreview == nil { selectedPreview = elapsedMS }
    peakImages = max(peakImages, visible.count { $0.preview.image != nil })
  }

  func captured(since: TimeInterval, failed: Bool) {
    captures += 1
    if failed { failures += 1 }
    captureDuration += ProcessInfo.processInfo.systemUptime - since
  }

  var summary: String {
    "performance presentation_ms=\(presentation.map(String.init) ?? "none")"
      + " selected_preview_ms=\(selectedPreview.map(String.init) ?? "none")"
      + " inventory_reloads=\(inventoryReloads) captures=\(captures)"
      + " capture_total_ms=\(Int(captureDuration * 1000)) failures=\(failures)"
      + " peak_images=\(peakImages)"
  }
}

final class OverlayPanel: NSPanel {
  override var canBecomeKey: Bool { false }
  override var canBecomeMain: Bool { false }
  var mouseDispatched: ((UInt64, Int64) -> Void)?

  override func sendEvent(_ event: NSEvent) {
    guard event.type == .leftMouseDown, let cg = event.cgEvent else {
      super.sendEvent(event)
      return
    }
    let hit = contentView?.hitTest(event.locationInWindow)
    dispatchMouseDown(cg.timestamp, number: cg.getIntegerValueField(.mouseEventNumber), hit: hit) {
      if let card = hit as? WindowCard {
        card.mouseDown(with: event)
      } else {
        super.sendEvent(event)
      }
    }
  }

  func dispatchMouseDown(_ timestamp: UInt64, number: Int64, hit: NSView?, send: () -> Void) {
    let dispatched = mouseDispatched
    // Scroller tracking may not return until mouse-up. Tile actions must go first.
    var view = hit
    while let current = view, !(current is NSScroller) { view = current.superview }
    if view != nil { dispatched?(timestamp, number) }
    send()
    if view == nil { dispatched?(timestamp, number) }
  }
}

final class FlippedView: NSView {
  override var isFlipped: Bool { true }
}

@MainActor
final class OverlayController: NSObject {
  enum Presentation {
    case idle, prepared, visible
  }
  let panel: OverlayPanel
  let scroll = NSScrollView()
  let rows = FlippedView()
  let panelMessage = NSTextField(wrappingLabelWithString: "")
  let previews: PreviewScheduler
  private(set) var presentation: Presentation = .idle
  var visible: Bool { presentation == .visible }
  private var prepared: Bool { presentation != .idle }
  private(set) var cards: [WindowCard] = []
  private(set) var selectedIndex = 0
  private(set) var sessionGeneration: UInt64 = 0
  private var mode: SwitcherMode?
  private let output: ResponseOutput
  private let faviconImages = FaviconImages()
  private var cardsByIdentity: [Entry.Identity: WindowCard] = [:]
  private var columns = 1
  private let gap: CGFloat = 10
  private let cardHeight: CGFloat = 180
  private var gridSize: NSSize = .zero
  private let panelFrame: @MainActor () -> NSRect
  private let metricsOutput: ((String) -> Void)?
  private(set) var metrics: OverlayMetrics?
  private var requestedFrame: NSRect = .zero
  private var reportedLayout: LayoutResponse?
  private var presentedNS: UInt64?
  private var pendingHighlight: UInt64?
  private var rendering = false

  init(
    capture: any WindowCapturing, output: ResponseOutput,
    panelFrame: @escaping @MainActor () -> NSRect = OverlayController.screenFrame,
    metricsOutput: ((String) -> Void)? = OverlayMetrics.output
  ) {
    self.metricsOutput = metricsOutput
    self.panelFrame = panelFrame
    self.output = output
    previews = PreviewScheduler(capture: capture)
    panel = OverlayPanel(
      contentRect: NSRect(x: 0, y: 0, width: 820, height: 470),
      styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    super.init()
    previews.overlay = self
    panel.title = "tiny-switcher"
    panel.isReleasedWhenClosed = false
    panel.isOpaque = true
    panel.backgroundColor = .windowBackgroundColor
    panel.level = .statusBar
    panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
    panel.hidesOnDeactivate = false
    panel.hasShadow = true
    panel.ignoresMouseEvents = false
    guard let content = panel.contentView else { fatalError("Panel content view missing") }
    scroll.hasVerticalScroller = true
    scroll.drawsBackground = false
    scroll.documentView = rows
    scroll.contentView.postsBoundsChangedNotifications = true
    NotificationCenter.default.addObserver(
      self, selector: #selector(viewportChanged(_:)), name: NSView.boundsDidChangeNotification,
      object: scroll.contentView)
    NotificationCenter.default.addObserver(
      self, selector: #selector(displayChanged(_:)),
      name: NSApplication.didChangeScreenParametersNotification, object: nil)
    content.addSubview(scroll)
    panelMessage.font = .systemFont(ofSize: 14, weight: .semibold)
    panelMessage.maximumNumberOfLines = 3
    panelMessage.alignment = .center
    panelMessage.isHidden = true
    panelMessage.wantsLayer = true
    panelMessage.layer?.backgroundColor =
      NSColor.windowBackgroundColor.withAlphaComponent(0.95).cgColor
    panelMessage.layer?.cornerRadius = 8
    content.addSubview(panelMessage)
  }

  @objc private func viewportChanged(_ notification: Notification) {
    // Layout can synchronously change the clip bounds before the grid is complete.
    if !rendering {
      acknowledgeVisibleHighlight()
      previews.requestPreviews()
    }
  }

  private func acknowledgeVisibleHighlight() {
    guard let revision = pendingHighlight, panel.isVisible,
      cards.indices.contains(selectedIndex), isVisible(cards[selectedIndex])
    else { return }
    pendingHighlight = nil
    panel.displayIfNeeded()
    output.send(
      .highlighted(
        HighlightReceipt(
          generation: sessionGeneration, revision: revision,
          uptimeNS: clock_gettime_nsec_np(CLOCK_UPTIME_RAW))))
  }

  @objc private func displayChanged(_ notification: Notification) {
    guard prepared, !rendering else { return }
    let frame = panelFrame()
    guard frame != requestedFrame || gridSize != scroll.contentSize else { return }
    let viewport = scroll.documentVisibleRect
    let reveal =
      cards.indices.contains(selectedIndex)
      && viewport.intersects(cards[selectedIndex].frame)
    let anchor = cards.first { viewport.intersects($0.frame) }
    let offset = viewport.minY - (anchor?.frame.minY ?? 0)
    rendering = true
    layoutPanel(frame)
    layoutGrid()
    if reveal {
      rows.scrollToVisible(cards[selectedIndex].frame)
    } else if let anchor {
      rows.scroll(NSPoint(x: 0, y: anchor.frame.minY + offset))
    }
    rendering = false
    reportLayout()
    acknowledgeVisibleHighlight()
    if visible { previews.requestPreviews() }
  }

  func isVisible(_ card: WindowCard) -> Bool {
    visible && cardsByIdentity[card.entry.identity] === card
      && scroll.documentVisibleRect.intersects(card.frame)
  }

  var visibleCards: [WindowCard] {
    let viewport = scroll.documentVisibleRect
    guard visible, !viewport.isEmpty else { return [] }
    let stride = cardHeight + gap
    let first = max(0, Int(floor(viewport.minY / stride))) * columns
    let end = min(cards.count, Int(ceil(viewport.maxY / stride)) * columns)
    guard first < end else { return [] }
    return cards[first..<end].filter { viewport.intersects($0.frame) }
  }

  func setNotice(_ message: String?) {
    guard visible, let message else {
      panelMessage.isHidden = true
      return
    }
    panelMessage.stringValue = message
    panelMessage.toolTip = message
    panelMessage.isHidden = false
  }

  func applyPages(_ pages: [PageBinding], generation: UInt64) {
    guard prepared, generation == sessionGeneration else { return }
    for page in pages { cardsByIdentity[page.identity]?.bindPage(page) }
  }

  func applyFavicons(_ icons: [Favicon], generation: UInt64) {
    guard prepared, generation == sessionGeneration else { return }
    for icon in icons {
      let identity = Entry.Identity(pid: icon.pid, windowID: icon.windowID)
      guard let card = cardsByIdentity[identity], let page = card.page,
        page.pageID == icon.pageID
      else { continue }
      card.favicon(icon, images: faviconImages)
    }
  }

  private func sendMouseAction(
    _ command: MouseCommand, card: WindowCard, generation: UInt64, event: NSEvent?
  ) {
    guard visible, generation == sessionGeneration, cardsByIdentity[card.entry.identity] === card
    else { return }
    let down = event?.type == .leftMouseDown ? event?.cgEvent : nil
    output.send(
      .mouse(
        MouseAction(
          command: command, generation: generation, pid: card.entry.pid,
          windowID: card.entry.windowID,
          mouseDownNS: down?.timestamp,
          eventNumber: down?.getIntegerValueField(.mouseEventNumber) ?? 0)))
  }

  private static func screenFrame() -> NSRect {
    let screen =
      NSScreen.screens.first(where: { NSMouseInRect(NSEvent.mouseLocation, $0.frame, false) })
      ?? NSScreen.main
    let area = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1024, height: 768)
    let width = min(1440, area.width - 40)
    let height = min(720, area.height - 40)
    return NSRect(x: area.midX - width / 2, y: area.midY - height / 2, width: width, height: height)
  }

  private func layoutPanel(_ frame: NSRect) {
    requestedFrame = frame
    let previous = panel.frame
    panel.setFrame(frame, display: false)
    if visible && panel.frame != previous { presentedNS = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
    let width = frame.width
    let height = frame.height
    scroll.frame = NSRect(x: 16, y: 16, width: width - 32, height: height - 32)
    panelMessage.frame = NSRect(x: 24, y: height / 2 - 30, width: width - 48, height: 60)
  }

  func select(_ selected: Int, generation: UInt64) {
    guard prepared, generation == sessionGeneration, cards.indices.contains(selected) else {
      return
    }
    panelMessage.isHidden = true
    updateSelection(selected)
    acknowledgeVisibleHighlight()
    if visible { previews.requestPreviews() }
  }

  private func updateSelection(_ selected: Int) {
    if selectedIndex != selected {
      cards[selectedIndex].select(false)
      selectedIndex = selected
      cards[selected].select(true)
    }
    rows.scrollToVisible(cards[selected].frame)
  }

  private func render(generation: UInt64, mode: SwitcherMode, entries: [Entry], selected: Int) {
    rendering = true
    defer { rendering = false }
    let newSession = self.mode != mode || generation != sessionGeneration
    sessionGeneration = generation
    let frame = panelFrame()
    panelMessage.isHidden = true
    // AppKit can round the requested panel origin to whole points.
    if !newSession, !entries.isEmpty, frame == requestedFrame, gridSize == scroll.contentSize,
      entries.elementsEqual(cards, by: { $0.identity == $1.entry.identity })
    {
      for (entry, card) in zip(entries, cards) where entry != card.entry {
        card.update(entry)
        card.layoutSubtreeIfNeeded()
      }
      if selectedIndex != selected { updateSelection(selected) }
      return
    }
    let previousSelection =
      cards.indices.contains(selectedIndex) ? cards[selectedIndex].entry.identity : nil
    let selectionWasVisible =
      previousSelection != nil
      && scroll.documentVisibleRect.intersects(cards[selectedIndex].frame)
    layoutPanel(frame)
    let revealSelection = shouldRevealSelection(
      entries, selected: selected, previous: previousSelection, wasVisible: selectionWasVisible,
      newSession: newSession)
    reconcileCards(entries, newSession: newSession)
    self.mode = mode
    selectedIndex = selected
    layoutGrid()
    guard !entries.isEmpty else {
      panelMessage.stringValue = "No remaining windows. Press Escape to close the switcher."
      panelMessage.toolTip = panelMessage.stringValue
      panelMessage.isHidden = false
      return
    }
    let selectedFrame = cards[selected].frame
    let movedOffscreen =
      selectionWasVisible && !scroll.documentVisibleRect.intersects(selectedFrame)
    if revealSelection || movedOffscreen {
      rows.scrollToVisible(selectedFrame)
    }
  }

  private func shouldRevealSelection(
    _ entries: [Entry], selected: Int, previous: Entry.Identity?, wasVisible: Bool,
    newSession: Bool
  ) -> Bool {
    guard !newSession, let previous else { return true }
    guard entries.indices.contains(selected) else { return false }
    if entries[selected].identity == previous {
      return wasVisible && (gridSize != scroll.contentSize || selectedIndex != selected)
    }
    // A replacement after closure must not undo manual scrolling.
    return entries.contains { $0.identity == previous }
  }

  private func retireCards() {
    previews.stop()
    for card in cards {
      card.clearPreview()
      card.clearFavicon()
      card.removeFromSuperview()
    }
    cards.removeAll()
    cardsByIdentity.removeAll()
  }

  private func reconcileCards(_ entries: [Entry], newSession: Bool) {
    if newSession { retireCards() }
    let token = sessionGeneration
    cards = entries.map { entry in
      if let card = cardsByIdentity.removeValue(forKey: entry.identity) {
        if card.entry != entry { card.update(entry) }
        return card
      } else {
        let card = WindowCard(entry: entry)
        card.faviconPresentation.onRetry = { [weak self] pageID in
          guard let self, self.prepared, self.sessionGeneration == token else { return }
          self.output.send(.retryFavicons(generation: token, pageID: pageID))
        }
        card.onSelect = { [weak self, weak card] event in
          guard let card else { return }
          self?.sendMouseAction(.select, card: card, generation: token, event: event)
        }
        card.onClose = { [weak self, weak card] in
          guard let card else { return }
          let unresolved = card.entry.windowID == nil && !card.entry.closed
          self?.sendMouseAction(
            unresolved ? .quit : .close, card: card, generation: token, event: NSApp.currentEvent)
        }
        rows.addSubview(card)
        return card
      }
    }
    for card in cardsByIdentity.values {
      card.clearPreview()
      card.clearFavicon()
      card.removeFromSuperview()
    }
    cardsByIdentity = Dictionary(uniqueKeysWithValues: cards.map { ($0.entry.identity, $0) })
  }

  private func layoutGrid() {
    gridSize = scroll.contentSize
    let width = gridSize.width
    let columns = max(1, Int((width + gap) / 200))
    self.columns = columns
    let cardWidth = (width - CGFloat(columns - 1) * gap) / CGFloat(columns)
    let rowCount = (cards.count + columns - 1) / columns
    rows.frame = NSRect(
      x: 0, y: 0, width: width,
      height: max(scroll.contentSize.height, CGFloat(rowCount) * (cardHeight + gap) - gap))
    for (index, card) in cards.enumerated() {
      card.frame = NSRect(
        x: CGFloat(index % columns) * (cardWidth + gap),
        y: CGFloat(index / columns) * (cardHeight + gap),
        width: cardWidth, height: cardHeight)
      card.select(index == selectedIndex)
      card.layoutSubtreeIfNeeded()
    }
  }

  func prepare(generation: UInt64, mode: SwitcherMode, entries: [Entry], selected: Int) {
    if visible { hide() }
    render(generation: generation, mode: mode, entries: entries, selected: selected)
    presentation = .prepared
    reportLayout()
  }

  func checkClick(generation: UInt64, mouseDownNS: UInt64) {
    guard visible, generation == sessionGeneration, var layout = reportedLayout else { return }
    // This reply follows any pending frame changes on the same output pipe.
    layout.checkedMouseDownNS = mouseDownNS
    output.send(.layout(layout))
  }

  private func reportLayout() {
    let frame = panel.frame
    let layout = LayoutResponse(
      generation: sessionGeneration, columns: columns,
      frame: [frame.minX, frame.minY, frame.maxX, frame.maxY], presentedNS: presentedNS)
    if layout != reportedLayout, output.send(.layout(layout)) { reportedLayout = layout }
  }

  func show(
    generation: UInt64, mode: SwitcherMode, entries: [Entry], selected: Int,
    shortcutNS: UInt64? = nil, highlightRevision: UInt64? = nil
  ) {
    if metricsOutput != nil, !visible || generation != sessionGeneration || self.mode != mode {
      finishMetrics()
      metrics = OverlayMetrics(shortcutNS: shortcutNS)
    }
    let firstShow = !visible || generation != sessionGeneration
    pendingHighlight = highlightRevision
    render(generation: generation, mode: mode, entries: entries, selected: selected)
    presentation = .visible
    panel.mouseDispatched = { [weak self] timestamp, number in
      self?.output.send(
        .mouseDispatched(
          MouseDispatch(generation: generation, mouseDownNS: timestamp, eventNumber: number)))
    }
    panel.orderFrontRegardless()
    if firstShow { presentedNS = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
    reportLayout()
    acknowledgeVisibleHighlight()
    metrics?.presented()
    previews.requestPreviews()
  }

  private func finishMetrics() {
    if let metrics { metricsOutput?(metrics.summary) }
    metrics = nil
  }

  func hide() {
    pendingHighlight = nil
    panel.mouseDispatched = nil
    reportedLayout = nil
    presentedNS = nil
    presentation = .idle
    mode = nil
    panel.orderOut(nil)
    retireCards()
    finishMetrics()
    panelMessage.isHidden = true
  }
}

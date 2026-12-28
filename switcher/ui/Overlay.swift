import AppKit

final class OverlayPanel: NSPanel {
  override var canBecomeKey: Bool { false }
  override var canBecomeMain: Bool { false }
}

final class FlippedView: NSView {
  override var isFlipped: Bool { true }
}

extension SwitcherUI {
  func configureOverlay() {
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
    if !rendering { requestPreviews() }
  }

  private func sendMouseAction(_ command: MouseCommand, card: WindowCard, generation: UInt64) {
    guard visible, generation == sessionGeneration, cardsByIdentity[card.entry.identity] === card
    else { return }
    send(
      .mouse(
        MouseAction(
          command: command, generation: generation, pid: card.entry.pid,
          windowID: card.entry.windowID)))
  }

  private func panelFrame() -> NSRect {
    let screen =
      NSScreen.screens.first(where: { NSMouseInRect(NSEvent.mouseLocation, $0.frame, false) })
      ?? NSScreen.main
    let area = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1024, height: 768)
    let width = min(1440, area.width - 40)
    let height = min(720, area.height - 40)
    return NSRect(x: area.midX - width / 2, y: area.midY - height / 2, width: width, height: height)
  }

  private func layoutPanel(_ frame: NSRect) {
    panel.setFrame(frame, display: false)
    let width = frame.width
    let height = frame.height
    scroll.frame = NSRect(x: 16, y: 16, width: width - 32, height: height - 32)
    panelMessage.frame = NSRect(x: 24, y: height / 2 - 30, width: width - 48, height: 60)
  }

  func render(mode: SwitcherMode, entries: [Entry], selected: Int) {
    rendering = true
    defer { rendering = false }
    let newSession = self.mode != mode || renderedSessionGeneration != sessionGeneration
    let frame = panelFrame()
    panelMessage.isHidden = true
    // AppKit can round the requested panel origin to whole points.
    if !newSession, !entries.isEmpty, frame == requestedFrame, gridSize == scroll.contentSize,
      entries.elementsEqual(cards, by: { $0 == $1.entry })
    {
      if selectedIndex != selected {
        cards[selectedIndex].select(false)
        selectedIndex = selected
        cards[selected].select(true)
        rows.scrollToVisible(cards[selected].frame)
      }
      return
    }
    let previousSelection =
      cards.indices.contains(selectedIndex) ? cards[selectedIndex].entry.identity : nil
    let revealSelection =
      newSession || previousSelection == nil
      || (entries.indices.contains(selected)
        && entries[selected].identity != previousSelection
        && entries.contains { $0.identity == previousSelection })
    requestedFrame = frame
    layoutPanel(frame)
    if newSession {
      generation &+= 1
      pending.removeAll()
      capture.clear()
      for card in cards {
        card.clearPreview()
        card.clearFavicon()
        card.removeFromSuperview()
      }
      cards.removeAll()
      cardsByIdentity.removeAll()
    }
    let token = sessionGeneration
    cards = entries.map { entry in
      if let card = cardsByIdentity.removeValue(forKey: entry.identity) {
        if card.entry != entry { card.update(entry) }
        return card
      } else {
        let card = WindowCard(entry: entry)
        card.onFaviconRetry = { [weak self] in
          guard let self, self.prepared, self.sessionGeneration == token else { return }
          self.send(.retryFavicons(generation: token))
        }
        card.onSelect = { [weak self, weak card] in
          guard let card else { return }
          self?.sendMouseAction(.select, card: card, generation: token)
        }
        card.onClose = { [weak self, weak card] in
          guard let card else { return }
          self?.sendMouseAction(.close, card: card, generation: token)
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
    pending.removeAll { cardsByIdentity[$0.entry.identity] !== $0 }
    renderedSessionGeneration = sessionGeneration
    self.mode = mode
    selectedIndex = selected
    let gap: CGFloat = 10
    let cardHeight: CGFloat = 180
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
      card.select(index == selected)
      card.layoutSubtreeIfNeeded()
    }
    guard !entries.isEmpty else {
      panelMessage.stringValue = "No remaining windows. Press Escape to close the switcher."
      panelMessage.toolTip = panelMessage.stringValue
      panelMessage.isHidden = false
      return
    }
    if revealSelection { rows.scrollToVisible(cards[selected].frame) }
  }

  func prepare(mode: SwitcherMode, entries: [Entry], selected: Int) {
    clearNotice()
    render(mode: mode, entries: entries, selected: selected)
    if !visible { presentation = .prepared }
    let layout = LayoutResponse(generation: sessionGeneration, columns: columns)
    if layout != reportedLayout, send(.layout(layout)) { reportedLayout = layout }
  }

  func show(mode: SwitcherMode, entries: [Entry], selected: Int) {
    prepare(mode: mode, entries: entries, selected: selected)
    presentation = .visible
    panel.orderFrontRegardless()
    startPreviews()
  }

  func hide() {
    reportedLayout = nil
    presentation = .idle
    mode = nil
    generation &+= 1
    pending.removeAll()
    refreshTimer?.invalidate()
    refreshTimer = nil
    for card in cards {
      card.clearPreview()
      card.clearFavicon()
    }
    capture.clear()
    panel.orderOut(nil)
    clearNotice()
  }
}

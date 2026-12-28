import AppKit

extension SwitcherUI {
  func startPreviews() {
    requestPreviews()
    if refreshTimer == nil {
      refreshTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
        MainActor.assumeIsolated {
          self?.requestPreviews()
        }
      }
    }
  }

  func requestPreviews() {
    pending.removeAll()
    guard visible, !cards.isEmpty else { return }
    let viewport = scroll.documentVisibleRect
    let allowed = capture.allowed
    let now = ProcessInfo.processInfo.systemUptime
    var eligible: [WindowCard] = []
    for card in cards {
      guard viewport.intersects(card.frame) else {
        card.retireOffscreenPreview()
        continue
      }
      guard card.entry.windowID != nil else { continue }
      guard allowed else {
        card.denyPreview()
        continue
      }
      if card === inFlight && card.previewRevision == inFlightRevision { continue }
      if card.lastAttempt == nil || now - (card.lastAttempt ?? now) >= 3 {
        eligible.append(card)
      }
    }
    let selected = cards[selectedIndex]
    pending = eligible.sorted {
      if ($0.lastAttempt == nil) != ($1.lastAttempt == nil) { return $0.lastAttempt == nil }
      if ($0 === selected) != ($1 === selected) { return $0 === selected }
      return ($0.lastAttempt ?? 0) < ($1.lastAttempt ?? 0)
    }
    guard !capturing, !pending.isEmpty else { return }
    capturing = true
    Task {
      while !pending.isEmpty {
        let card = pending.removeFirst()
        guard visible, let id = card.entry.windowID,
          cardsByIdentity[card.entry.identity] === card,
          scroll.documentVisibleRect.intersects(card.frame)
        else { continue }
        let token = generation
        let revision = card.previewRevision
        inFlight = card
        inFlightRevision = revision
        defer { inFlight = nil }
        card.lastAttempt = ProcessInfo.processInfo.systemUptime
        if card.preview.image == nil && card.lastError == nil {
          card.status("Loading preview...")
        }
        do {
          let image = try await capture.image(
            pid: card.entry.pid, id: id, fullscreen: card.entry.fullscreen)
          guard visible, generation == token, card.previewRevision == revision,
            cardsByIdentity[card.entry.identity] === card,
            scroll.documentVisibleRect.intersects(card.frame)
          else { continue }
          card.preview.image = NSImage(cgImage: image, size: .zero)
          card.lastError = nil
          card.status(nil)
        } catch {
          guard visible, generation == token, card.previewRevision == revision,
            cardsByIdentity[card.entry.identity] === card,
            scroll.documentVisibleRect.intersects(card.frame)
          else { continue }
          let message = "Preview unavailable: \(error)"
          if card.lastError != message { log("Capture \(card.entry.pid)/\(id): \(error)") }
          card.lastError = message
          let detail = (error as? UiError)?.description ?? error.localizedDescription
          card.status(
            card.preview.image == nil ? "Preview unavailable" : "Previous capture", detail: detail)
          card.previewMessage.toolTip = message
        }
      }
      capturing = false
    }
  }

  func resetPreviews() {
    generation &+= 1
    capture.clear()
    for card in cards { card.lastAttempt = nil }
    requestPreviews()
  }
}

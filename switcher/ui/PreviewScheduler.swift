import AppKit

@MainActor
final class PreviewScheduler {
  weak var overlay: OverlayController?
  private let capture: any WindowCapturing
  var allowed: Bool { capture.allowed }
  private(set) var generation: UInt64 = 0
  private(set) var pending: [WindowCard] = []
  private(set) var inFlight: WindowCard?
  private var inFlightRevision: UInt64 = 0
  private(set) var capturing = false
  private(set) var refreshTimer: Timer?

  init(capture: any WindowCapturing) {
    self.capture = capture
  }

  func stop() {
    generation &+= 1
    pending.removeAll()
    refreshTimer?.invalidate()
    refreshTimer = nil
    capture.clear()
  }

  func startPreviews() {
    requestPreviews()
    if refreshTimer == nil {
      refreshTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] timer in
        guard let self else {
          timer.invalidate()
          return
        }
        MainActor.assumeIsolated {
          self.requestPreviews()
        }
      }
    }
  }

  func requestPreviews() {
    pending.removeAll()
    guard let overlay, overlay.visible, !overlay.cards.isEmpty else { return }
    let viewport = overlay.scroll.documentVisibleRect
    let allowed = capture.allowed
    let now = ProcessInfo.processInfo.systemUptime
    var eligible: [WindowCard] = []
    for card in overlay.cards {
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
    let selected = overlay.cards[overlay.selectedIndex]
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
        guard self.overlay?.isVisible(card) == true, let id = card.entry.windowID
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
          guard generation == token, card.previewRevision == revision,
            self.overlay?.isVisible(card) == true
          else { continue }
          card.preview.image = NSImage(cgImage: image, size: .zero)
          card.lastError = nil
          card.status(nil)
        } catch {
          guard generation == token, card.previewRevision == revision,
            self.overlay?.isVisible(card) == true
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
    for card in overlay?.cards ?? [] { card.lastAttempt = nil }
    requestPreviews()
  }
}

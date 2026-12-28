import AppKit

@MainActor
final class PreviewScheduler {
  weak var overlay: OverlayController?
  private let capture: any WindowCapturing
  var allowed: Bool { capture.allowed }
  private(set) var generation: UInt64 = 0
  private var visibleCards: Set<WindowCard> = []
  private(set) var pending: ArraySlice<WindowCard> = []
  private(set) var inFlight: WindowCard?
  private var inFlightGeneration: UInt64 = 0
  private var inFlightRevision: UInt64 = 0
  private(set) var capturing = false
  private(set) var refreshTimer: Timer?
  private(set) var refreshDeadline: TimeInterval?
  private let refreshInterval: TimeInterval = 3

  init(capture: any WindowCapturing) {
    self.capture = capture
  }

  func stop() {
    generation &+= 1
    pending.removeAll()
    visibleCards.removeAll()
    scheduleRefresh(at: nil)
    capture.clear()
  }

  private func scheduleRefresh(at deadline: TimeInterval?) {
    guard deadline != refreshDeadline else { return }
    refreshTimer?.invalidate()
    refreshTimer = nil
    refreshDeadline = deadline
    guard let deadline else { return }
    let delay = max(0, deadline - ProcessInfo.processInfo.systemUptime)
    refreshTimer = Timer.scheduledTimer(withTimeInterval: delay, repeats: false) { [weak self] _ in
      MainActor.assumeIsolated {
        self?.refreshDeadline = nil
        self?.refreshTimer = nil
        self?.requestPreviews()
      }
    }
  }

  private func denyPreviews() {
    pending.removeAll()
    guard !visibleCards.isEmpty else { return }
    for card in visibleCards { card.denyPreview() }
    let retry = ProcessInfo.processInfo.systemUptime + refreshInterval
    scheduleRefresh(at: min(refreshDeadline ?? .infinity, retry))
  }

  func requestPreviews() {
    pending.removeAll()
    guard let overlay, overlay.visible else { return }
    let cards = overlay.visibleCards.filter { $0.entry.windowID != nil }
    let current = Set(cards)
    for card in visibleCards.subtracting(current) { card.retireOffscreenPreview() }
    visibleCards = current
    guard !cards.isEmpty else {
      scheduleRefresh(at: nil)
      return
    }
    let now = ProcessInfo.processInfo.systemUptime
    guard capture.allowed else {
      denyPreviews()
      return
    }
    let selected = overlay.cards[overlay.selectedIndex]
    if overlay.metrics != nil, current.contains(selected), selected.preview.image != nil {
      overlay.metrics?.previewDisplayed(selected: true, visible: current)
    }
    var fresh: [WindowCard] = []
    var refresh: [WindowCard] = []
    var next = TimeInterval.infinity
    for card in cards {
      if card === inFlight && generation == inFlightGeneration
        && card.previewRevision == inFlightRevision
      {
        let deadline = (card.lastAttempt ?? now) + refreshInterval
        if deadline > now { next = min(next, deadline) }
        continue
      }
      if let attempt = card.lastAttempt {
        let deadline = attempt + refreshInterval
        if deadline > now {
          next = min(next, deadline)
        } else {
          refresh.append(card)
        }
      } else if card === selected {
        fresh.insert(card, at: 0)
      } else {
        fresh.append(card)
      }
    }
    scheduleRefresh(at: next.isFinite ? next : nil)
    refresh.sort {
      if ($0 === selected) != ($1 === selected) { return $0 === selected }
      return ($0.lastAttempt ?? 0) < ($1.lastAttempt ?? 0)
    }
    pending = (fresh + refresh)[...]
    guard !capturing, !pending.isEmpty else { return }
    capturing = true
    Task {
      while let card = pending.popFirst() {
        guard self.overlay?.isVisible(card) == true, let id = card.entry.windowID
        else { continue }
        let token = generation
        let revision = card.previewRevision
        inFlight = card
        inFlightGeneration = token
        inFlightRevision = revision
        defer {
          inFlight = nil
          if generation == token, card.previewRevision == revision,
            self.overlay?.isVisible(card) == true, let attempt = card.lastAttempt
          {
            scheduleRefresh(at: min(refreshDeadline ?? .infinity, attempt + refreshInterval))
          }
        }
        let start = ProcessInfo.processInfo.systemUptime
        card.lastAttempt = start
        let metrics = self.overlay?.metrics
        if card.preview.image == nil && card.lastError == nil {
          card.status("Loading preview...")
        }
        do {
          let image = try await capture.image(
            pid: card.entry.pid, id: id, fullscreen: card.entry.fullscreen, metrics: metrics)
          metrics?.captured(since: start, failed: false)
          guard generation == token else { continue }
          guard capture.allowed else {
            denyPreviews()
            continue
          }
          guard card.previewRevision == revision,
            let overlay = self.overlay, overlay.isVisible(card)
          else { continue }
          card.preview.image = NSImage(cgImage: image, size: .zero)
          metrics?.previewDisplayed(
            selected: overlay.cards[overlay.selectedIndex] === card, visible: visibleCards)
          card.lastError = nil
          card.status(nil)
        } catch {
          metrics?.captured(since: start, failed: true)
          guard generation == token else { continue }
          if error is PreviewPermissionDenied || !capture.allowed {
            denyPreviews()
            continue
          }
          guard card.previewRevision == revision, self.overlay?.isVisible(card) == true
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
      pending = []
      capturing = false
    }
  }

  func resetPreviews() {
    generation &+= 1
    capture.clear()
    for card in visibleCards { card.lastAttempt = nil }
    requestPreviews()
  }
}

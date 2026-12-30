import AppKit

@MainActor
final class PreviewScheduler {
  weak var overlay: OverlayController?
  private let capture: any WindowCapturing
  var allowed: Bool { capture.allowed }
  private(set) var generation: UInt64 = 0
  private var visibleCards: Set<WindowCard> = []
  private(set) var pending: ArraySlice<WindowCard> = []
  private struct Attempt {
    let card: WindowCard
    let generation: UInt64
    let revision: UInt64
    let deadline: TimeInterval
  }
  private var attempt: Attempt?
  var inFlight: WindowCard? { attempt?.card }
  private var worker: Task<Void, Never>?
  var capturing: Bool { worker != nil }
  private(set) var refreshTimer: Timer?
  private(set) var refreshDeadline: TimeInterval?
  private let refreshInterval: TimeInterval = 3

  init(capture: any WindowCapturing) {
    self.capture = capture
  }

  func stop() {
    generation &+= 1
    worker?.cancel()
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

  private func isCurrent(_ card: WindowCard) -> Bool {
    guard let attempt else { return false }
    return card === attempt.card && generation == attempt.generation
      && card.previewRevision == attempt.revision
  }

  private func currentOverlay(for card: WindowCard) -> OverlayController? {
    guard isCurrent(card), let overlay, overlay.isVisible(card)
    else { return nil }
    return overlay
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
    guard capture.allowed else {
      denyPreviews()
      return
    }
    let selected = overlay.cards[overlay.selectedIndex]
    if overlay.metrics != nil, current.contains(selected), selected.preview.image != nil {
      overlay.metrics?.previewDisplayed(selected: true, visible: current)
    }
    let now = ProcessInfo.processInfo.systemUptime
    let plan = prioritize(cards, selected: selected, now: now)
    var deadline = plan.deadline
    pending = plan.cards[...]
    if let attempt {
      if attempt.deadline <= now {
        worker?.cancel()
        for card in cards where isCurrent(card) || pending.contains(card) {
          let detail = "Waiting for ScreenCaptureKit to respond."
          card.lastError = detail
          card.status(
            card.preview.image == nil ? "Preview unavailable" : "Previous capture", detail: detail)
        }
        deadline = min(deadline ?? .infinity, now + refreshInterval)
      } else {
        deadline = min(deadline ?? .infinity, attempt.deadline)
      }
    }
    scheduleRefresh(at: deadline)
    startCaptures()
  }

  func prioritize(_ cards: [WindowCard], selected: WindowCard, now: TimeInterval)
    -> (cards: [WindowCard], deadline: TimeInterval?)
  {
    var fresh: [WindowCard] = []
    var refresh: [WindowCard] = []
    var next = TimeInterval.infinity
    for card in cards {
      if isCurrent(card) {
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
    refresh.sort {
      if ($0 === selected) != ($1 === selected) { return $0 === selected }
      return ($0.lastAttempt ?? 0) < ($1.lastAttempt ?? 0)
    }
    return (fresh + refresh, next.isFinite ? next : nil)
  }

  private func startCaptures() {
    guard !capturing, !pending.isEmpty else { return }
    worker = Task {
      // ScreenCaptureKit may ignore cancellation. Keep the slot until it returns.
      defer {
        worker = nil
        if pending.isEmpty { pending = [] }
        startCaptures()
      }
      while !Task.isCancelled, let card = pending.popFirst() {
        guard self.overlay?.isVisible(card) == true, let id = card.entry.windowID
        else { continue }
        let start = ProcessInfo.processInfo.systemUptime
        let deadline = start + refreshInterval
        attempt = Attempt(
          card: card, generation: generation, revision: card.previewRevision, deadline: deadline)
        scheduleRefresh(at: min(refreshDeadline ?? .infinity, deadline))
        defer {
          if currentOverlay(for: card) != nil {
            if Task.isCancelled { card.lastAttempt = ProcessInfo.processInfo.systemUptime }
            if let last = card.lastAttempt {
              scheduleRefresh(at: min(refreshDeadline ?? .infinity, last + refreshInterval))
            }
          }
          attempt = nil
        }
        card.lastAttempt = start
        let metrics = self.overlay?.metrics
        if card.preview.image == nil && card.lastError == nil {
          card.status("Loading preview...")
        }
        let result: Result<CGImage, Error>
        do {
          result = .success(
            try await capture.image(
              pid: card.entry.pid, id: id, fullscreen: card.entry.fullscreen, metrics: metrics)
          )
          metrics?.captured(since: start, failed: false)
        } catch {
          result = .failure(error)
          metrics?.captured(since: start, failed: true)
        }
        guard generation == attempt?.generation else { continue }
        if case .failure(is PreviewPermissionDenied) = result {
          denyPreviews()
          continue
        }
        guard capture.allowed else {
          denyPreviews()
          continue
        }
        guard let overlay = currentOverlay(for: card) else { continue }
        switch result {
        case .success(let image):
          card.preview.image = NSImage(cgImage: image, size: .zero)
          metrics?.previewDisplayed(
            selected: overlay.cards[overlay.selectedIndex] === card, visible: visibleCards)
          card.lastError = nil
          card.status(nil)
        case .failure(let error):
          let message = "Preview unavailable: \(error)"
          if card.lastError != message { log("Capture \(card.entry.pid)/\(id): \(error)") }
          card.lastError = message
          let detail = (error as? UiError)?.description ?? error.localizedDescription
          card.status(
            card.preview.image == nil ? "Preview unavailable" : "Previous capture", detail: detail)
          card.previewMessage.toolTip = message
        }
      }
    }
  }

  func resetPreviews() {
    generation &+= 1
    worker?.cancel()
    capture.clear()
    for card in visibleCards { card.lastAttempt = nil }
    requestPreviews()
  }
}

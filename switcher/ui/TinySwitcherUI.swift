import AppKit

@MainActor
final class SwitcherUI: NSObject, NSApplicationDelegate {
  let panel: OverlayPanel
  let scroll = NSScrollView()
  var rendering = false
  let rows = FlippedView()
  let panelMessage = NSTextField(wrappingLabelWithString: "")
  let status: NSStatusItem
  let notice = NSMenuItem(title: "", action: nil, keyEquivalent: "")
  var noticeDismissalTask: Task<Void, Never>?
  let inputPermission = NSMenuItem(
    title: "Input Monitoring settings...", action: nil, keyEquivalent: "")
  let launchAtLogin = NSMenuItem(
    title: "Launch at Login", action: nil, keyEquivalent: "")
  let loginSettings = NSMenuItem(
    title: "Login Items settings...", action: nil, keyEquivalent: "")
  let versionDescription =
    "tiny-switcher \(BuildInfo.version) (build \(BuildInfo.build), \(BuildInfo.revision))"
  let pasteboard: NSPasteboard
  let loginItem: any LoginItemManaging
  let capture: any WindowCapturing
  var previewPermissionTask: Task<Void, Never>?
  let openURL: (URL) -> Bool
  var generation: UInt64 = 0
  var pending: [WindowCard] = []
  var inFlight: WindowCard?
  var inFlightRevision: UInt64 = 0
  var capturing = false
  enum Presentation {
    case idle, prepared, visible
  }
  var presentation: Presentation = .idle
  var visible: Bool { presentation == .visible }
  var prepared: Bool { presentation != .idle }
  var cards: [WindowCard] = []
  var selectedIndex = 0
  var mode: SwitcherMode?
  var refreshTimer: Timer?
  private var readinessSent = false
  var sessionGeneration: UInt64 = 0
  var renderedSessionGeneration: UInt64 = 0
  let responseOutput: (Data) throws -> Void
  private let faviconImages = FaviconImages()
  var cardsByIdentity: [Entry.Identity: WindowCard] = [:]
  var columns = 1
  var gridSize: NSSize = .zero
  var requestedFrame: NSRect = .zero
  var reportedLayout: LayoutResponse?

  init(
    capture: any WindowCapturing,
    loginItem: any LoginItemManaging = LoginItem(),
    pasteboard: NSPasteboard = .general,
    openURL: @escaping (URL) -> Bool = { NSWorkspace.shared.open($0) },
    responseOutput: @escaping (Data) throws -> Void = {
      try FileHandle.standardOutput.write(contentsOf: $0)
    }
  ) {
    self.capture = capture
    self.loginItem = loginItem
    self.pasteboard = pasteboard
    self.openURL = openURL
    self.responseOutput = responseOutput
    panel = OverlayPanel(
      contentRect: NSRect(x: 0, y: 0, width: 820, height: 470),
      styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    status = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
    super.init()
    configureOverlay()
    configureMenuBar()
  }

  func applicationDidFinishLaunching(_ notification: Notification) {
    if !readinessSent {
      readinessSent = send(.ready)
    }
  }

  func receive(_ message: Message) throws {
    try message.validate()
    switch message {
    case .prepare(let mode, let selected, let entries, let generation):
      sessionGeneration = generation
      prepare(mode: mode, entries: entries, selected: selected)
    case .show(let mode, let selected, let entries, let generation):
      sessionGeneration = generation
      show(mode: mode, entries: entries, selected: selected)
    case .hide: hide()
    case .resetPreviews: resetPreviews()
    case .permissions(let required):
      inputPermission.isHidden = !required
    case .error(let text): showError(text)
    case .notice(let text): showNotice(text)
    case .favicons(let generation, let icons):
      if prepared, generation == sessionGeneration {
        for icon in icons {
          let identity = Entry.Identity(pid: icon.pid, windowID: icon.windowID)
          cardsByIdentity[identity]?.favicon(icon, images: faviconImages)
        }
      }
    case .faviconAccess(let available):
      if available {
        showNotice("Safari favicon cache is readable.")
      } else {
        showNotice(
          "Cannot read Safari's favicon cache. Add tiny-switcher in Full Disk Access, enable it, then restart."
        )
        openPrivacy("Privacy_AllFiles")
      }
    }
  }

  @discardableResult
  func send(_ response: UiResponse) -> Bool {
    do {
      try responseOutput(response.encoded())
      return true
    } catch {
      showNotice("Cannot send UI response: \(error)")
      return false
    }
  }
}

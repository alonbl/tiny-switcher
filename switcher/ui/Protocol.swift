import Foundation

struct Entry: Decodable, Sendable, Equatable {
  struct Identity: Hashable, Sendable {
    let pid: Int32
    let windowID: UInt32?
  }

  let pid: Int32
  let windowID: UInt32?
  let title: String
  let appName: String
  let minimized: Bool
  let closed: Bool
  let fullscreen: Bool?

  var identity: Identity { Identity(pid: pid, windowID: windowID) }

  enum CodingKeys: String, CodingKey {
    case pid, title, minimized, closed, fullscreen
    case windowID = "window_id"
    case appName = "app_name"
  }
}

enum SwitcherMode: String, Decodable, Sendable {
  case allWindows = "all_windows"
  case appWindows = "app_windows"
}

enum Message: Decodable, Sendable {
  case checkClick(generation: UInt64, mouseDownNS: UInt64)
  case select(generation: UInt64, selected: Int)
  case prepare(mode: SwitcherMode, selected: Int, entries: [Entry], generation: UInt64)
  case show(
    mode: SwitcherMode, selected: Int, entries: [Entry], generation: UInt64,
    shortcutNS: UInt64? = nil, highlightRevision: UInt64? = nil)
  case hide
  case resetPreviews
  case permissions(accessibility: Bool, listenAccess: Bool, inputMonitoringRequired: Bool)
  case error(String)
  case notice(String)
  case pages(generation: UInt64, pages: [PageBinding])
  case favicons(generation: UInt64, icons: [Favicon])
  case faviconAccess(available: Bool)

  private enum Command: String, Decodable {
    case prepare, show, select, hide, permissions, error, notice, pages, favicons
    case resetPreviews = "resetpreviews"
    case checkClick = "checkclick"
    case faviconAccess = "faviconaccess"
  }

  private enum CodingKeys: String, CodingKey {
    case command, mode, selected, entries, message, pages, icons, available
    case accessibility
    case listenAccess = "listen_access"
    case inputMonitoringRequired = "input_monitoring_required"
    case shortcutNS = "shortcut_ns"
    case highlightRevision = "highlight_revision"
    case mouseDownNS = "mouse_down_ns"
    case generation
  }

  init(from decoder: Decoder) throws {
    let values = try decoder.container(keyedBy: CodingKeys.self)
    switch try values.decode(Command.self, forKey: .command) {
    case .checkClick:
      self = .checkClick(
        generation: try values.decode(UInt64.self, forKey: .generation),
        mouseDownNS: try values.decode(UInt64.self, forKey: .mouseDownNS))
    case .select:
      self = .select(
        generation: try values.decode(UInt64.self, forKey: .generation),
        selected: try values.decode(Int.self, forKey: .selected))
    case .prepare:
      self = .prepare(
        mode: try values.decode(SwitcherMode.self, forKey: .mode),
        selected: try values.decode(Int.self, forKey: .selected),
        entries: try values.decode([Entry].self, forKey: .entries),
        generation: try values.decode(UInt64.self, forKey: .generation))
    case .show:
      self = .show(
        mode: try values.decode(SwitcherMode.self, forKey: .mode),
        selected: try values.decode(Int.self, forKey: .selected),
        entries: try values.decode([Entry].self, forKey: .entries),
        generation: try values.decode(UInt64.self, forKey: .generation),
        shortcutNS: try values.decodeIfPresent(UInt64.self, forKey: .shortcutNS),
        highlightRevision: try values.decodeIfPresent(UInt64.self, forKey: .highlightRevision))
    case .hide: self = .hide
    case .resetPreviews: self = .resetPreviews
    case .permissions:
      self = .permissions(
        accessibility: try values.decode(Bool.self, forKey: .accessibility),
        listenAccess: try values.decode(Bool.self, forKey: .listenAccess),
        inputMonitoringRequired: try values.decode(Bool.self, forKey: .inputMonitoringRequired))
    case .error: self = .error(try values.decode(String.self, forKey: .message))
    case .notice: self = .notice(try values.decode(String.self, forKey: .message))
    case .pages:
      self = .pages(
        generation: try values.decode(UInt64.self, forKey: .generation),
        pages: try values.decode([PageBinding].self, forKey: .pages))
    case .favicons:
      self = .favicons(
        generation: try values.decode(UInt64.self, forKey: .generation),
        icons: try values.decode([Favicon].self, forKey: .icons))
    case .faviconAccess:
      self = .faviconAccess(available: try values.decode(Bool.self, forKey: .available))
    }
    try validate()
  }

  private func validate() throws {
    switch self {
    case .checkClick(let generation, _):
      guard generation > 0 else { throw UiError("Invalid click generation") }
    case .select(let generation, let selected):
      guard generation > 0, selected >= 0 else { throw UiError("Invalid selection") }
    case .show(_, let selected, let entries, let generation, _, _),
      .prepare(_, let selected, let entries, let generation):
      guard generation > 0,
        entries.indices.contains(selected) || (entries.isEmpty && selected == 0),
        Set(entries.map(\.identity)).count == entries.count,
        entries.allSatisfy({
          $0.pid > 0 && $0.windowID != 0
            && $0.title.unicodeScalars.contains { !$0.properties.isWhitespace && $0 != "\u{200B}" }
            && (!$0.closed || $0.windowID == nil)
            && ($0.windowID != nil || (!$0.minimized && $0.fullscreen != true))
        })
      else { throw UiError("Invalid show message") }
    case .pages(let generation, let pages):
      guard generation > 0, Set(pages.map(\.identity)).count == pages.count,
        pages.allSatisfy({
          $0.pid > 0 && $0.windowID > 0 && ($0.pageID.map { $0 > 0 } ?? true)
        })
      else { throw UiError("Invalid page bindings") }
    case .favicons(let generation, let icons):
      guard generation > 0,
        icons.allSatisfy({
          $0.pid > 0 && $0.windowID > 0
            && ($0.pageID.map { $0 > 0 } ?? ($0.data == nil))
            && ($0.data.map { !$0.isEmpty && $0.count <= 256 * 1024 } ?? true)
        })
      else { throw UiError("Invalid favicon response") }
    case .hide, .resetPreviews, .permissions, .error, .notice, .faviconAccess: break
    }
  }
}

struct PageBinding: Decodable, Sendable, Equatable {
  let pid: Int32
  let windowID: UInt32
  let pageID: UInt64?
  var identity: Entry.Identity { Entry.Identity(pid: pid, windowID: windowID) }

  enum CodingKeys: String, CodingKey {
    case pid
    case windowID = "window_id"
    case pageID = "page_id"
  }
}

struct Favicon: Decodable, Sendable, Equatable {
  let pid: Int32
  let windowID: UInt32
  let pageID: UInt64?
  let data: Data?
  let status: String

  enum CodingKeys: String, CodingKey {
    case pid, data, status
    case windowID = "window_id"
    case pageID = "page_id"
  }
}

enum MouseCommand: String, Encodable {
  case select, close, quit
}

struct MouseAction: Encodable {
  let command: MouseCommand
  let generation: UInt64
  let pid: Int32
  let windowID: UInt32?
  var mouseDownNS: UInt64?
  var eventNumber: Int64 = 0

  enum CodingKeys: String, CodingKey {
    case command, generation, pid
    case eventNumber = "event_number"
    case windowID = "window_id"
    case mouseDownNS = "mouse_down_ns"
  }
}

enum UiResponse {
  case ready, requestAccessibility, requestInputMonitoring, requestFaviconAccess, resetPermissions,
    quit
  case loginItemUnregistered
  case mouse(MouseAction)
  case layout(LayoutResponse)
  case mouseDispatched(MouseDispatch)
  case highlighted(HighlightReceipt)
  case retryFavicons(generation: UInt64, pageID: UInt64)

  func encoded() throws -> Data {
    var data: Data
    switch self {
    case .ready: data = Data("READY".utf8)
    case .requestAccessibility: data = Data("REQUEST_ACCESSIBILITY".utf8)
    case .requestInputMonitoring: data = Data("REQUEST_INPUT_MONITORING".utf8)
    case .requestFaviconAccess: data = Data("REQUEST_FAVICON_ACCESS".utf8)
    case .resetPermissions: data = Data("RESET_PERMISSIONS".utf8)
    case .quit: data = Data("QUIT".utf8)
    case .loginItemUnregistered: data = Data("LOGIN_ITEM_UNREGISTERED".utf8)
    case .mouse(let action): data = try JSONEncoder().encode(action)
    case .layout(let layout): data = try JSONEncoder().encode(layout)
    case .mouseDispatched(let dispatch): data = try JSONEncoder().encode(dispatch)
    case .highlighted(let receipt): data = try JSONEncoder().encode(receipt)
    case .retryFavicons(let generation, let pageID):
      data = try JSONEncoder().encode(FaviconRetry(generation: generation, pageID: pageID))
    }
    data.append(10)
    return data
  }
}

struct HighlightReceipt: Encodable {
  let command = "highlighted"
  let generation: UInt64
  let revision: UInt64
  let uptimeNS: UInt64
  enum CodingKeys: String, CodingKey {
    case command, generation, revision
    case uptimeNS = "uptime_ns"
  }
}

struct FaviconRetry: Encodable {
  let command = "retryfavicons"
  let generation: UInt64
  let pageID: UInt64
  enum CodingKeys: String, CodingKey {
    case command, generation
    case pageID = "page_id"
  }
}

struct MouseDispatch: Encodable {
  let command = "dispatched"
  let generation: UInt64
  let mouseDownNS: UInt64
  let eventNumber: Int64
  enum CodingKeys: String, CodingKey {
    case command, generation
    case eventNumber = "event_number"
    case mouseDownNS = "mouse_down_ns"
  }
}

struct LayoutResponse: Encodable, Equatable {
  enum Command: String, Encodable { case layout }
  let command = Command.layout
  let generation: UInt64
  let columns: Int
  let frame: [CGFloat]
  var presentedNS: UInt64?
  var checkedMouseDownNS: UInt64?
  enum CodingKeys: String, CodingKey {
    case command, generation, columns, frame
    case presentedNS = "presented_ns"
    case checkedMouseDownNS = "checked_mouse_down_ns"
  }
}

struct UiError: Error, CustomStringConvertible {
  let description: String
  init(_ description: String) { self.description = description }
}

func log(_ text: String) {
  FileHandle.standardError.write(Data("tiny-switcher UI: \(text)\n".utf8))
}

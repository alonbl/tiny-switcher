import Foundation

struct IPCReader {
  static let maximumMessageBytes = 1024 * 1024
  private let read: () throws -> Data
  private var buffered = Data()
  private var offset = 0

  init(read: @escaping () throws -> Data) {
    self.read = read
  }

  init(descriptor: Int32) {
    self.init {
      var bytes = [UInt8](repeating: 0, count: 8192)
      while true {
        let count = Darwin.read(descriptor, &bytes, bytes.count)
        if count >= 0 { return Data(bytes.prefix(count)) }
        if errno != EINTR {
          throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
        }
      }
    }
  }

  mutating func next() throws -> Data? {
    var line = Data()
    while true {
      if offset == buffered.count {
        buffered = try read()
        offset = 0
        if buffered.isEmpty {
          guard line.isEmpty else { throw UiError("Truncated IPC message at EOF") }
          return nil
        }
      }
      let newline = buffered[offset...].firstIndex(of: 10)
      let end = newline ?? buffered.endIndex
      guard end - offset <= Self.maximumMessageBytes - line.count else {
        throw UiError("IPC message exceeds 1 MiB")
      }
      line.append(contentsOf: buffered[offset..<end])
      offset = end
      if newline != nil {
        offset += 1
        guard String(data: line, encoding: .utf8) != nil else {
          throw UiError("IPC message is not valid UTF-8")
        }
        return line
      }
    }
  }

  mutating func deliver(
    _ receive: @MainActor @Sendable (Result<Message?, Error>) -> Void
  ) {
    dispatchPrecondition(condition: .notOnQueue(.main))
    while true {
      let result: Result<Message?, Error>
      do {
        result = .success(try next().map { try JSONDecoder().decode(Message.self, from: $0) })
      } catch {
        result = .failure(error)
      }
      // Only the input worker waits. One delivery (including EOF/error) may be
      // in flight, so a busy AppKit thread backpressures the pipe in order.
      DispatchQueue.main.sync { receive(result) }
      guard case .success(.some) = result else { return }
    }
  }
}

import Foundation

@MainActor
final class ResponseOutput {
  private let write: ((Data) throws -> Void)?
  private let channel: DispatchIO?
  private let capacity: Int
  private var pending = 0
  private var finishing: (() -> Void)?
  private var failed = false
  private var watchdog: Task<Void, Never>?
  var onFailure: ((String) -> Void)?

  init(write: @escaping (Data) throws -> Void) {
    self.write = write
    channel = nil
    capacity = 1
  }

  init(pipe: FileHandle, capacity: Int = 256) {
    write = nil
    self.capacity = capacity
    channel = DispatchIO(type: .stream, fileDescriptor: pipe.fileDescriptor, queue: .main) {
      [pipe] _ in withExtendedLifetime(pipe) {}
    }
  }

  @discardableResult
  func send(_ response: UiResponse, delivered: @escaping @MainActor () -> Void = {}) -> Bool {
    guard !failed, finishing == nil else { return false }
    do {
      let data = try response.encoded()
      if let write {
        try write(data)
        delivered()
        return true
      }
      guard let channel, pending < capacity else { throw UiError("UI response queue full") }
      pending += 1
      if pending == 1 { watchProgress() }
      let bytes = data.withUnsafeBytes { DispatchData(bytes: $0) }
      channel.write(offset: 0, data: bytes, queue: .main) { done, _, error in
        guard done else { return }
        MainActor.assumeIsolated {
          guard !self.failed else { return }
          guard error == 0 else {
            self.fail(POSIXError(POSIXErrorCode(rawValue: error) ?? .EIO))
            return
          }
          self.pending -= 1
          if self.finishing == nil || self.pending == 0 { self.watchProgress() }
          delivered()
          if self.pending == 0 { self.finishing?() }
        }
      }
      return true
    } catch {
      fail(error)
      return false
    }
  }

  func finish(_ completion: @escaping () -> Void) {
    guard finishing == nil, !failed else { return }
    finishing = completion
    channel?.close()
    watchProgress()
    if pending == 0 { completion() }
  }

  private func watchProgress() {
    watchdog?.cancel()
    guard pending > 0 else { return }
    watchdog = Task { [weak self] in
      do { try await Task.sleep(for: .seconds(1)) } catch { return }
      guard !Task.isCancelled else { return }
      self?.fail(UiError("UI response write timed out"))
    }
  }

  private func fail(_ error: Error) {
    if channel != nil {
      failed = true
      watchdog?.cancel()
      channel?.close(flags: .stop)
    }
    onFailure?("Cannot send UI response: \(error)")
  }
}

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

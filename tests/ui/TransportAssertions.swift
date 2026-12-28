import Foundation

extension ResponseOutput {
  static func testPipe() async throws {
    let pipe = Pipe()
    let output = ResponseOutput(pipe: pipe.fileHandleForWriting)
    var delivered = false
    var finished = false
    var failure: String?
    output.onFailure = { failure = $0 }
    guard output.send(.ready), output.send(.requestAccessibility, delivered: { delivered = true }),
      output.send(.quit), !delivered
    else { throw UiError("Responses were not queued asynchronously") }
    output.finish { finished = true }
    guard !finished, !output.send(.ready) else {
      throw UiError("Output did not seal before draining")
    }
    for _ in 0..<200 where !finished && failure == nil {
      try await Task.sleep(for: .milliseconds(10))
    }
    let reader = pipe.fileHandleForReading.fileDescriptor
    var bytes = [UInt8](repeating: 0, count: 128)
    guard fcntl(reader, F_SETFL, O_NONBLOCK) == 0 else {
      throw UiError("Cannot configure test pipe")
    }
    let count = Darwin.read(reader, &bytes, bytes.count)
    guard finished, delivered, failure == nil, count > 0,
      bytes.prefix(count).elementsEqual("READY\nREQUEST_ACCESSIBILITY\nQUIT\n".utf8)
    else { throw UiError(failure ?? "Output did not drain in order") }

    let full = Pipe()
    let bounded = ResponseOutput(pipe: full.fileHandleForWriting, capacity: 1)
    bounded.onFailure = { failure = $0 }
    guard bounded.send(.ready), !bounded.send(.quit), failure?.contains("queue full") == true,
      !bounded.send(.ready)
    else { throw UiError("Output overflow did not fail the channel") }

    let broken = Pipe()
    try broken.fileHandleForReading.close()
    let closed = ResponseOutput(pipe: broken.fileHandleForWriting)
    failure = nil
    delivered = false
    closed.onFailure = { failure = $0 }
    closed.send(.requestAccessibility) { delivered = true }
    for _ in 0..<200 where failure == nil {
      try await Task.sleep(for: .milliseconds(10))
    }
    guard !delivered, failure?.contains("Cannot send UI response") == true, !closed.send(.quit)
    else { throw UiError("Broken output was reported as delivered") }

    let stalled = Pipe()
    defer { withExtendedLifetime(stalled) {} }
    let writer = stalled.fileHandleForWriting.fileDescriptor
    guard fcntl(writer, F_SETFL, O_NONBLOCK) == 0 else {
      throw UiError("Cannot configure test pipe")
    }
    while Darwin.write(writer, bytes, bytes.count) > 0 {}
    guard errno == EAGAIN else { throw UiError("Cannot fill test pipe") }
    let blocked = ResponseOutput(pipe: stalled.fileHandleForWriting)
    failure = nil
    blocked.onFailure = { failure = $0 }
    blocked.send(.quit)
    blocked.finish { delivered = true }
    for _ in 0..<200 where failure == nil {
      try await Task.sleep(for: .milliseconds(10))
    }
    guard !delivered, failure?.contains("timed out") == true else {
      throw UiError("Stalled output did not bound shutdown")
    }
  }
}

private final class DeliveryProgress: @unchecked Sendable {
  private let lock = NSLock()
  private var completed = 0

  func value() -> Int {
    lock.withLock { completed }
  }

  func advance() {
    lock.withLock { completed += 1 }
  }
}

@MainActor
private final class DeliveryState {
  var error: String?
  var eof = false
}

extension IPCReader {
  static func testFraming() throws {
    let text = "{\"command\":\"notice\",\"message\":\"日本語\"}\n"
    let frames = Data((text + "{\"command\":\"hide\"}\n").utf8)
    for chunkSize in [1, 8192] {
      var offset = 0
      var reader = IPCReader {
        let end = min(offset + chunkSize, frames.count)
        defer { offset = end }
        return Data(frames[offset..<end])
      }
      guard let first = try reader.next(),
        case .notice("日本語") = try JSONDecoder().decode(Message.self, from: first),
        let second = try reader.next(),
        case .hide = try JSONDecoder().decode(Message.self, from: second),
        try reader.next() == nil
      else { throw UiError("Fragmented/coalesced UTF-8 IPC framing failed") }
    }

    var remaining = maximumMessageBytes
    var exact = IPCReader {
      if remaining > 0 {
        let count = min(remaining, 8192)
        remaining -= count
        return Data(repeating: 32, count: count)
      }
      return Data([10])
    }
    guard try exact.next()?.count == maximumMessageBytes else {
      throw UiError("Exact IPC size limit was rejected")
    }

    for (data, expected) in [
      (Data(repeating: 32, count: maximumMessageBytes + 1), "exceeds 1 MiB"),
      (Data([0xff, 10]), "not valid UTF-8"),
      (Data(#"{"command":"hide"}"#.utf8), "Truncated"),
    ] {
      var offset = 0
      var invalid = IPCReader {
        let end = min(offset + 8192, data.count)
        defer { offset = end }
        return Data(data[offset..<end])
      }
      var rejected = false
      do {
        _ = try invalid.next()
      } catch let error as UiError {
        rejected = error.description.contains(expected)
      }
      guard rejected else { throw UiError("Invalid IPC frame accepted: \(expected)") }
    }
  }

  @MainActor static func testDelivery() async throws {
    let progress = DeliveryProgress()
    let state = DeliveryState()
    let watchdog = DispatchWorkItem {
      log("IPC delivery test timed out")
      exit(1)
    }
    DispatchQueue.global().asyncAfter(deadline: .now() + 10, execute: watchdog)
    defer { watchdog.cancel() }
    await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
      DispatchQueue.global().async {
        var supplied = 0
        var reader = IPCReader {
          guard supplied == progress.value() else {
            throw UiError("IPC read ahead of unfinished main-thread delivery")
          }
          guard supplied < 256 else { return Data() }
          defer { supplied += 1 }
          return Data("{\"command\":\"notice\",\"message\":\"\(supplied)\"}\n".utf8)
        }
        reader.deliver { result in
          switch result {
          case .success(.notice(let value)):
            if value != String(progress.value()) {
              state.error = "IPC delivery order changed"
            }
            progress.advance()
          case .success(.none):
            state.eof = true
            if progress.value() != 256 { state.error = "EOF overtook queued IPC messages" }
          case .success:
            state.error = "Unexpected IPC message"
          case .failure(let error):
            state.error = "\(error)"
          }
        }
        continuation.resume()
      }
    }
    guard state.eof, state.error == nil else {
      throw UiError(state.error ?? "IPC EOF was not delivered")
    }
  }
}

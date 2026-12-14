import Foundation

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

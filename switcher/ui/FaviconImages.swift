import CoreGraphics
import CryptoKit
import Foundation
import ImageIO

@MainActor
final class FaviconPresentation {
  enum Update {
    case appIcon
    case image(CGImage)
    case status(String)
  }

  var onRetry: ((UInt64) -> Void)?
  private(set) var task: Task<Void, Never>?
  private var page: UInt64?
  private var identity: FaviconImages.Identity?
  private var failure: (digest: SHA256.Digest, status: String)?
  private var hasImage = false

  func clear() {
    task?.cancel()
    task = nil
    page = nil
    identity = nil
    failure = nil
    hasImage = false
  }

  func apply(
    _ result: Favicon, images: FaviconImages,
    render: @escaping (Update) -> Void
  ) {
    if result.pageID == nil || page != result.pageID {
      clear()
      render(.appIcon)
    } else {
      task?.cancel()
    }
    guard let pageID = result.pageID else {
      render(.status(result.status))
      return
    }
    page = pageID
    task = Task { [weak self] in
      guard let incoming = await images.identity(for: result), !Task.isCancelled, let self
      else { return }
      // Rust schedules retries. Report every failed lookup, even when its bytes are unchanged.
      if let failure, incoming.digest == failure.digest {
        if identity != incoming {
          identity = incoming
          render(.status(hasImage ? "Previous favicon; \(failure.status)" : failure.status))
        }
        onRetry?(pageID)
        return
      }
      guard identity != incoming else { return }
      if !hasImage {
        render(.status(result.status))
        let previous = await images.previousImage(for: pageID)
        guard !Task.isCancelled else { return }
        if let previous {
          hasImage = true
          render(.image(previous))
        }
      }
      guard let digest = incoming.digest else {
        // Rust already schedules retries for cache misses.
        identity = incoming
        if hasImage { render(.status("Previous favicon; \(result.status)")) }
        return
      }
      do {
        let image = try await images.image(for: result)
        guard !Task.isCancelled else { return }
        identity = incoming
        failure = nil
        hasImage = true
        render(.image(image))
        render(.status(result.status))
      } catch is CancellationError {
      } catch {
        guard !Task.isCancelled else { return }
        identity = incoming
        let detail = (error as? UiError)?.description ?? error.localizedDescription
        let status = "Favicon unavailable: \(detail); retrying"
        render(.status(hasImage ? "Previous favicon; \(status)" : status))
        if failure?.status != status { log(status) }
        failure = (digest, status)
        onRetry?(pageID)
      }
    }
  }
}

actor FaviconImages {
  struct Identity: Equatable, Sendable {
    let pageID: UInt64
    let digest: SHA256.Digest?
    let status: String
  }

  func identity(for result: Favicon) -> Identity? {
    guard !Task.isCancelled, let pageID = result.pageID else { return nil }
    return Identity(
      pageID: pageID, digest: result.data.map { SHA256.hash(data: $0) }, status: result.status)
  }

  private struct Cached {
    let image: CGImage
    let data: Data
    var usedAt: TimeInterval
  }

  private var images: [UInt64: Cached] = [:]
  private let now: @Sendable () -> TimeInterval
  private static let maximumBytes = 256 * 1024

  init(now: @escaping @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }) {
    self.now = now
  }

  func previousImage(for pageID: UInt64) -> CGImage? {
    images[pageID]?.usedAt = now()
    return images[pageID]?.image
  }

  func image(for favicon: Favicon) throws -> CGImage {
    try Task.checkCancellation()
    guard let pageID = favicon.pageID else { throw UiError("Favicon has no page identity") }
    guard let data = favicon.data else { throw UiError(favicon.status) }
    let time = now()
    if let cached = images[pageID], cached.data == data {
      images[pageID]?.usedAt = time
      return cached.image
    }
    let image = try Self.decode(data)
    try Task.checkCancellation()
    if images[pageID] == nil, images.count >= 128,
      let oldest = images.min(by: { $0.value.usedAt < $1.value.usedAt })?.key
    {
      images.removeValue(forKey: oldest)
    }
    images[pageID] = Cached(image: image, data: data, usedAt: time)
    return image
  }

  static func decode(_ data: Data) throws -> CGImage {
    guard !data.isEmpty, data.count <= maximumBytes,
      let source = CGImageSourceCreateWithData(data as CFData, nil)
    else { throw UiError("Favicon is invalid or exceeds image limits") }
    let count = CGImageSourceGetCount(source)
    guard (1...64).contains(count) else {
      throw UiError("Favicon is invalid or exceeds image limits")
    }
    var bestIndex = 0
    var bestWidth = 0
    var bestHeight = 0
    for index in 0..<count {
      guard
        let properties = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any],
        let width = properties[kCGImagePropertyPixelWidth] as? Int,
        let height = properties[kCGImagePropertyPixelHeight] as? Int,
        width > 0, height > 0, width <= 4096, height <= 4096
      else { throw UiError("Favicon is invalid or exceeds image limits") }
      if width * height > bestWidth * bestHeight {
        bestIndex = index
        bestWidth = width
        bestHeight = height
      }
    }
    guard
      let image = CGImageSourceCreateThumbnailAtIndex(
        source, bestIndex,
        [
          kCGImageSourceCreateThumbnailFromImageAlways: true,
          kCGImageSourceThumbnailMaxPixelSize: min(128, max(bestWidth, bestHeight)),
          kCGImageSourceCreateThumbnailWithTransform: true,
        ] as CFDictionary)
    else { throw UiError("Favicon is invalid or exceeds image limits") }
    return image
  }

}

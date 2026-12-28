import CoreGraphics
import CryptoKit
import Foundation
import ImageIO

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

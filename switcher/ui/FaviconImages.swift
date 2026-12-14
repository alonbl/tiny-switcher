import CoreGraphics
import Foundation
import ImageIO

actor FaviconImages {
  var images: [String: (CGImage, TimeInterval)] = [:]
  private var inlineImages: [Data: CGImage] = [:]
  private static let maximumBytes = 256 * 1024

  func image(at path: String) throws -> CGImage {
    try Task.checkCancellation()
    let now = ProcessInfo.processInfo.systemUptime
    if let (image, time) = images[path], now - time < 30 { return image }
    let file = try FileHandle(forReadingFrom: URL(fileURLWithPath: path))
    defer {
      do { try file.close() } catch { log("Cannot close favicon file: \(error)") }
    }
    let data = try file.read(upToCount: Self.maximumBytes + 1) ?? Data()
    let image = try Self.decode(data)
    trim()
    images[path] = (image, now)
    return image
  }

  func image(for favicon: Favicon) throws -> CGImage {
    try Task.checkCancellation()
    if let data = favicon.data {
      if let image = inlineImages[data] { return image }
      let image = try Self.decode(data)
      trim()
      inlineImages[data] = image
      return image
    }
    guard let path = favicon.path else { throw UiError("Favicon has no image source") }
    return try image(at: path)
  }

  private func trim() {
    if images.count + inlineImages.count >= 128 {
      images.removeAll()
      inlineImages.removeAll()
    }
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

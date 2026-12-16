import AppKit

@main
struct AppIcon {
  @MainActor
  static func main() throws {
    guard CommandLine.arguments.count == 2 else {
      throw NSError(
        domain: "AppIcon", code: 1,
        userInfo: [NSLocalizedDescriptionKey: "Usage: app-icon <output.iconset>"])
    }
    let directory = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    for size in [16, 32, 128, 256, 512] {
      for scale in [1, 2] {
        let pixels = size * scale
        guard
          let bitmap = NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
          let context = NSGraphicsContext(bitmapImageRep: bitmap)
        else {
          throw NSError(
            domain: "AppIcon", code: 2,
            userInfo: [NSLocalizedDescriptionKey: "Cannot allocate icon bitmap"])
        }
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = context
        context.cgContext.clear(CGRect(x: 0, y: 0, width: pixels, height: pixels))
        context.cgContext.scaleBy(x: CGFloat(pixels) / 1024, y: CGFloat(pixels) / 1024)
        draw()
        NSGraphicsContext.restoreGraphicsState()
        guard let png = bitmap.representation(using: .png, properties: [:]) else {
          throw NSError(
            domain: "AppIcon", code: 3,
            userInfo: [NSLocalizedDescriptionKey: "Cannot encode icon PNG"])
        }
        let suffix = scale == 2 ? "@2x" : ""
        try png.write(to: directory.appendingPathComponent("icon_\(size)x\(size)\(suffix).png"))
      }
    }
  }

  @MainActor
  private static func draw() {
    let background = NSBezierPath(
      roundedRect: NSRect(x: 80, y: 80, width: 864, height: 864), xRadius: 192, yRadius: 192)
    NSGraphicsContext.saveGraphicsState()
    let shadow = NSShadow()
    shadow.shadowColor = NSColor.black.withAlphaComponent(0.24)
    shadow.shadowBlurRadius = 24
    shadow.shadowOffset = NSSize(width: 0, height: -12)
    shadow.set()
    color(0x1748A0).setFill()
    background.fill()
    NSGraphicsContext.restoreGraphicsState()
    NSGradient(colors: [color(0x173B91), color(0x287CE0), color(0x39C9C1)])!
      .draw(in: background, angle: 45)

    window(
      NSRect(x: 208, y: 430, width: 432, height: 320),
      fill: color(0xB6DFFF), header: color(0x3269B3))
    NSGraphicsContext.saveGraphicsState()
    shadow.shadowColor = color(0x10295D).withAlphaComponent(0.28)
    shadow.shadowBlurRadius = 28
    shadow.shadowOffset = NSSize(width: 0, height: -12)
    shadow.set()
    window(
      NSRect(x: 364, y: 258, width: 452, height: 338),
      fill: color(0xF4FCFF), header: color(0xD5EBF8))
    NSGraphicsContext.restoreGraphicsState()

    color(0x167AAB).setStroke()
    arrow(from: NSPoint(x: 456, y: 436), to: NSPoint(x: 724, y: 436), direction: 1)
    arrow(from: NSPoint(x: 724, y: 350), to: NSPoint(x: 456, y: 350), direction: -1)
  }

  @MainActor
  private static func window(_ rect: NSRect, fill: NSColor, header: NSColor) {
    let outline = NSBezierPath(roundedRect: rect, xRadius: 40, yRadius: 40)
    fill.setFill()
    outline.fill()
    NSGraphicsContext.saveGraphicsState()
    outline.addClip()
    header.setFill()
    NSRect(x: rect.minX, y: rect.maxY - 64, width: rect.width, height: 64).fill()
    fill.blended(withFraction: 0.35, of: color(0x1748A0))!.setFill()
    for offset in [36, 64, 92] {
      NSBezierPath(
        ovalIn: NSRect(x: rect.minX + CGFloat(offset), y: rect.maxY - 39, width: 14, height: 14)
      ).fill()
    }
    NSGraphicsContext.restoreGraphicsState()
  }

  @MainActor
  private static func arrow(from start: NSPoint, to end: NSPoint, direction: CGFloat) {
    let path = NSBezierPath()
    path.lineWidth = 26
    path.lineCapStyle = .round
    path.lineJoinStyle = .round
    path.move(to: start)
    path.line(to: end)
    path.move(to: NSPoint(x: end.x - direction * 38, y: end.y + 32))
    path.line(to: end)
    path.line(to: NSPoint(x: end.x - direction * 38, y: end.y - 32))
    path.stroke()
  }

  private static func color(_ rgb: UInt32) -> NSColor {
    NSColor(
      srgbRed: CGFloat((rgb >> 16) & 255) / 255,
      green: CGFloat((rgb >> 8) & 255) / 255,
      blue: CGFloat(rgb & 255) / 255, alpha: 1)
  }
}

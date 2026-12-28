// Draws the disk image's window: the blue of the App's own pages falling to white, and the arrow
// from the App to 应用程序. Finder shows a window with a picture light in both appearances, with
// black labels, so there is only the light one.
//
//   swift background.swift <folder>    -> background.png, background@2x.png
import AppKit

let size = NSSize(width: 640, height: 380)
let folder = URL(fileURLWithPath: CommandLine.arguments[1])
func color(_ hex: Int) -> NSColor {
    NSColor(srgbRed: CGFloat(hex >> 16) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: 1)
}

for scale in [1, 2] {
    let bitmap = NSBitmapImageRep(
        bitmapDataPlanes: nil, pixelsWide: Int(size.width) * scale, pixelsHigh: Int(size.height) * scale,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    bitmap.size = size
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
    // `overviewTop` in apps/colors.toml.
    NSGradient(starting: .white, ending: color(0xE0EFFF))!
        .draw(in: NSRect(x: 0, y: size.height * 0.35, width: size.width, height: size.height * 0.65), angle: 90)
    NSColor.white.setFill()
    NSRect(x: 0, y: 0, width: size.width, height: size.height * 0.35).fill()
    // Level with the icons' middle (180 from the top), halfway between them.
    let y = size.height - 180
    let arrow = NSBezierPath()
    arrow.lineWidth = 4
    arrow.lineCapStyle = .round
    arrow.lineJoinStyle = .round
    arrow.move(to: NSPoint(x: 292, y: y))
    arrow.line(to: NSPoint(x: 348, y: y))
    arrow.move(to: NSPoint(x: 331, y: y + 17))
    arrow.line(to: NSPoint(x: 348, y: y))
    arrow.line(to: NSPoint(x: 331, y: y - 17))
    color(0x9AA3AF).setStroke()
    arrow.stroke()
    let name = scale == 1 ? "background.png" : "background@2x.png"
    try! bitmap.representation(using: .png, properties: [:])!.write(to: folder.appending(path: name))
}

// Render the same Sweeper mark into the ten standard macOS iconset slots.
// Usage: swift scripts/render-icon.swift <directory.iconset>
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let space = CGColorSpace(name: CGColorSpace.sRGB)!
func color(_ rgb: Int, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat(rgb >> 16 & 255) / 255,
            green: CGFloat(rgb >> 8 & 255) / 255,
            blue: CGFloat(rgb & 255) / 255, alpha: alpha)
}
func pt(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }

func gradient(_ c: CGContext, from: CGPoint, to: CGPoint, _ colors: [CGColor], _ stops: [CGFloat]) {
    let g = CGGradient(colorsSpace: space, colors: colors as CFArray, locations: stops)!
    c.drawLinearGradient(g, start: from, end: to, options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
}

// Keep the opaque tile on Apple's 824-point grid. An exterior shadow can
// make Finder inset the entire image again onto a second background plate.
func tile(_ inset: CGFloat) -> CGPath {
    let width = 1024 - 2 * inset
    return CGPath(roundedRect: CGRect(x: inset, y: inset, width: width, height: width),
                  cornerWidth: width * 0.225, cornerHeight: width * 0.225, transform: nil)
}

// A sheared, softly bevelled bar. Three decreasing bars form the sweep.
func blade(_ x: CGFloat, _ y: CGFloat, _ width: CGFloat, _ height: CGFloat) -> CGPath {
    let p = CGMutablePath()
    let slant = height * 0.80
    let r: CGFloat = 11
    p.move(to: pt(x + slant + r, y))
    p.addLine(to: pt(x + width - r, y))
    p.addQuadCurve(to: pt(x + width - r * 0.55, y + r), control: pt(x + width + 3, y))
    p.addLine(to: pt(x + width - slant + r * 0.55, y + height - r))
    p.addQuadCurve(to: pt(x + width - slant - r, y + height), control: pt(x + width - slant, y + height))
    p.addLine(to: pt(x + r, y + height))
    p.addQuadCurve(to: pt(x + r * 0.55, y + height - r), control: pt(x - 3, y + height))
    p.addLine(to: pt(x + slant - r * 0.55, y + r))
    p.addQuadCurve(to: pt(x + slant + r, y), control: pt(x + slant, y))
    p.closeSubpath()
    return p
}

func render(_ size: Int, to url: URL) throws {
    let c = CGContext(data: nil, width: size, height: size, bitsPerComponent: 8,
                      bytesPerRow: size * 4, space: space,
                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    let scale = CGFloat(size) / 1024
    c.translateBy(x: 0, y: CGFloat(size))
    c.scaleBy(x: scale, y: -scale)
    let face = tile(100)

    c.addPath(face)
    c.clip()
    gradient(c, from: pt(260, 80), to: pt(680, 970),
             [color(0x32634e), color(0x204a3b), color(0x103629), color(0x0a271e)], [0, 0.38, 0.75, 1])
    let glow = CGGradient(colorsSpace: space, colors: [color(0x8bcbb3, 0.25), color(0x8bcbb3, 0)] as CFArray,
                          locations: [0, 1])!
    c.drawRadialGradient(glow, startCenter: pt(270, 120), startRadius: 0,
                        endCenter: pt(270, 120), endRadius: 560, options: [])
    c.addPath(tile(102))
    c.setLineWidth(5)
    c.setStrokeColor(color(0xc1e0c0, 0.18))
    c.strokePath()

    for (x, y, w, h, bright, mint) in [
        (336, 277, 448, 107, 0xf0f7ce, 0xb1daaa),
        (272, 439, 445, 107, 0xe1f3ca, 0x91cb9e),
        (221, 601, 346, 107, 0xcfeab7, 0x7dbc8a)
    ] {
        let top = blade(CGFloat(x), CGFloat(y), CGFloat(w), CGFloat(h))
        c.saveGState()
        c.translateBy(x: 0, y: 12)
        c.setShadow(offset: CGSize(width: 0, height: -11 * scale), blur: 16 * scale,
                    color: color(0x041c14, 0.40))
        c.addPath(top)
        c.setFillColor(color(0x507e61))
        c.fillPath()
        c.restoreGState()
        c.saveGState()
        c.addPath(top)
        c.clip()
        gradient(c, from: pt(CGFloat(x) + 50, CGFloat(y) - 35), to: pt(CGFloat(x+w-35), CGFloat(y+h+30)),
                 [color(bright), color(mint)], [0, 1])
        c.addPath(top)
        c.setStrokeColor(color(0xfffeed, 0.58))
        c.setLineWidth(4)
        c.strokePath()
        c.restoreGState()
    }

    let destination = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)!
    CGImageDestinationAddImage(destination, c.makeImage()!, nil)
    guard CGImageDestinationFinalize(destination) else { throw CocoaError(.fileWriteUnknown) }
}

let dir = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
for points in [16, 32, 128, 256, 512] {
    for scale in [1, 2] {
        let suffix = scale == 1 ? "" : "@2x"
        try render(points * scale, to: dir.appendingPathComponent("icon_\(points)x\(points)\(suffix).png"))
    }
}

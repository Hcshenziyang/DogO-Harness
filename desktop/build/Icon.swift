import AppKit

func chunk(_ name: String, _ bytes: Data) -> Data {
    var length = UInt32(bytes.count + 8).bigEndian
    return Data(name.utf8) + Data(bytes: &length, count: 4) + bytes
}
var icons = Data()
for (pt, tags) in [(16, ["icp4","ic11"]), (32, ["icp5","ic12"]), (128, ["ic07","ic13"]),
                   (256, ["ic08","ic14"]), (512, ["ic09","ic10"])] {
    for scale in 1...2 {
        let width = pt * scale
        let context = CGContext(data: nil, width: width, height: width, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
        let ratio = CGFloat(width)/64
        context.scaleBy(x: ratio, y: ratio)
        let tile = CGPath(roundedRect: CGRect(x: 5, y: 5, width: 54, height: 54), cornerWidth: 13, cornerHeight: 13, transform: nil)
        context.addPath(tile)
        context.setFillColor(CGColor(red: 0.82, green: 0.33, blue: 0.18, alpha: 1))
        context.fillPath()
        context.translateBy(x: 12, y: 52)
        context.scaleBy(x: 0.83, y: -0.83)
        context.setLineWidth(7)
        context.setLineCap(.round)
        context.setStrokeColor(CGColor(gray: 1, alpha: 1))
        context.move(to: CGPoint(x: 10, y: 37))
        context.addLine(to: CGPoint(x: 10, y: 11))
        context.addQuadCurve(to: CGPoint(x: 16, y: 5), control: CGPoint(x: 10, y: 5))
        context.addLine(to: CGPoint(x: 21, y: 5))
        context.addCurve(to: CGPoint(x: 21, y: 43), control1: CGPoint(x: 48, y: 5), control2: CGPoint(x: 48, y: 43))
        context.addLine(to: CGPoint(x: 10, y: 43))
        context.strokePath()
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fillEllipse(in: CGRect(x: 18, y: 19, width: 10, height: 10))
        let rep = NSBitmapImageRep(cgImage: context.makeImage()!)
        icons += chunk(tags[scale-1], rep.representation(using: .png, properties: [:])!)
    }
}
try chunk("icns", icons).write(to: URL(fileURLWithPath: CommandLine.arguments[1]))

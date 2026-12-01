// Recover a transparent image from two opaque renders of the same artwork, one
// over white and one over black (difference matting):
//     alpha = 1 - (white - black),  colour = black / alpha
// Quick Look always rasterises SVG onto white, so this is how make-icon.sh gets
// the icon's rounded corners and soft shadow back as real transparency.
//
//   swift scripts/matte.swift on-white.png on-black.png out.png
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

func load(_ path: String) -> (pixels: [UInt8], width: Int, height: Int) {
    guard let src = CGImageSourceCreateWithURL(URL(fileURLWithPath: path) as CFURL, nil),
          let img = CGImageSourceCreateImageAtIndex(src, 0, nil) else {
        fatalError("cannot read \(path)")
    }
    let w = img.width, h = img.height
    var px = [UInt8](repeating: 0, count: w * h * 4)
    let ctx = CGContext(data: &px, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                        space: CGColorSpace(name: CGColorSpace.sRGB)!,
                        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    ctx.draw(img, in: CGRect(x: 0, y: 0, width: w, height: h))
    return (px, w, h)
}

let args = CommandLine.arguments
guard args.count == 4 else {
    FileHandle.standardError.write("usage: matte.swift on-white.png on-black.png out.png\n".data(using: .utf8)!)
    exit(2)
}
let white = load(args[1]), black = load(args[2])
guard white.width == black.width, white.height == black.height else { fatalError("size mismatch") }

var out = [UInt8](repeating: 0, count: white.pixels.count)
for i in stride(from: 0, to: out.count, by: 4) {
    // Alpha from the channel with the largest difference is the most robust.
    var diff = 0
    for c in 0..<3 { diff = max(diff, Int(white.pixels[i + c]) - Int(black.pixels[i + c])) }
    let a = max(0, min(255, 255 - diff))
    // Premultiplied output: the colour over black *is* colour × alpha.
    for c in 0..<3 { out[i + c] = UInt8(min(Int(black.pixels[i + c]), a)) }
    out[i + 3] = UInt8(a)
}

let ctx = CGContext(data: &out, width: white.width, height: white.height, bitsPerComponent: 8,
                    bytesPerRow: white.width * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: args[3]) as CFURL,
                                           UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
guard CGImageDestinationFinalize(dest) else { fatalError("cannot write \(args[3])") }

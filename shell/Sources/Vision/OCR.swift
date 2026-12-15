import CoreGraphics
import Foundation
import ImageIO
import Vision

// `ocr.request` → `ocr.result`. The core captures a window to a PNG and says where that window sits on
// screen (`origin`, global points, top-left). Vision reads the text (accurate level) and the shell
// answers with each line's box in global points, so the core can point at it. On-device only.

enum OCRGeometry {
    /// A box in image pixels (top-left origin) → global points, scaling the image onto `origin`
    /// (a 2x capture has twice the pixels of its window's points).
    static func globalRect(pixel: CGRect, imageSize: CGSize, origin: Rect) -> Rect {
        guard imageSize.width > 0, imageSize.height > 0 else { return origin }
        let sx = origin.w / Double(imageSize.width)
        let sy = origin.h / Double(imageSize.height)
        return Rect(x: origin.x + Double(pixel.minX) * sx,
                    y: origin.y + Double(pixel.minY) * sy,
                    w: Double(pixel.width) * sx,
                    h: Double(pixel.height) * sy)
    }
}

enum OCR {
    private static let log = Log("ocr")

    /// Reads `pngPath` and returns the `ocr.result` for `request`. Errors answer with no boxes, so the
    /// core never waits on a reply that will not come.
    static func recognize(request: UInt64, pngPath: String, origin: Rect) async -> ShellMsg {
        let url = URL(fileURLWithPath: pngPath)
        guard let size = imageSize(url) else {
            log.error("ocr \(request): cannot read \(pngPath)")
            return .ocrResult(request: request, boxes: [])
        }
        var req = RecognizeTextRequest()
        req.recognitionLevel = .accurate
        req.usesLanguageCorrection = true
        do {
            let observations = try await req.perform(on: url)
            let boxes = observations.compactMap { o -> TextBox? in
                guard let best = o.topCandidates(1).first, !best.string.isEmpty else { return nil }
                let px = o.boundingBox.toImageCoordinates(size, origin: .upperLeft)
                return TextBox(text: best.string, frame: OCRGeometry.globalRect(pixel: px, imageSize: size, origin: origin),
                               confidence: best.confidence)
            }
            return .ocrResult(request: request, boxes: boxes)
        } catch {
            log.error("ocr \(request) failed: \(error)")
            return .ocrResult(request: request, boxes: [])
        }
    }

    /// `recognize` in the background; `completion` runs on the main queue.
    static func recognize(request: UInt64, pngPath: String, origin: Rect,
                          completion: @escaping (ShellMsg) -> Void) {
        let done = Unchecked(value: completion)
        Task.detached {
            let reply = Unchecked(value: await recognize(request: request, pngPath: pngPath, origin: origin))
            DispatchQueue.main.async { done.value(reply.value) }
        }
    }

    /// `recognize`, waiting on the calling thread. For tests and command-line use, not the main thread
    /// of the app.
    static func recognizeBlocking(request: UInt64, pngPath: String, origin: Rect) -> ShellMsg {
        let result = Locked<ShellMsg>(.ocrResult(request: request, boxes: []))
        let done = DispatchSemaphore(value: 0)
        Task.detached {
            let reply = await recognize(request: request, pngPath: pngPath, origin: origin)
            result.with { $0 = reply }
            done.signal()
        }
        done.wait()
        return result.with { $0 }
    }

    /// Pixel size of the image at `url`, without decoding it.
    static func imageSize(_ url: URL) -> CGSize? {
        guard let src = CGImageSourceCreateWithURL(url as CFURL, nil),
              let props = CGImageSourceCopyPropertiesAtIndex(src, 0, nil) as? [CFString: Any],
              let w = props[kCGImagePropertyPixelWidth] as? Int,
              let h = props[kCGImagePropertyPixelHeight] as? Int
        else { return nil }
        return CGSize(width: w, height: h)
    }
}

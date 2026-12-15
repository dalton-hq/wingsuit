import Foundation

// Length-prefixed frames, byte for byte the same as crates/proto/src/frame.rs:
//   [u32 BE len = 1 + payload.count][u8 kind][payload]
// Kind 1 is UTF-8 JSON. Kind 2 is audio: [u64 BE t_ns][i16 LE samples…].

let frameKindJSON: UInt8 = 1
let frameKindAudio: UInt8 = 2
/// Largest accepted `len` field (kind byte plus payload): 1 MiB.
let maxFrame = 1 << 20

enum Frame: Equatable {
    case json(Data)
    case audio(tNs: UInt64, samples: [Int16])
}

enum FrameError: Error, Equatable {
    /// A frame's `len` field was over `maxFrame`.
    case tooLarge(Int)
    /// The kind byte was unknown. A zero-length frame (no kind byte) is `unknownKind(0)`.
    case unknownKind(UInt8)
    /// An audio payload was shorter than its timestamp or had an odd sample byte count.
    case badAudio
}

/// Encodes a frame, header included. Throws `tooLarge` when the peer's decoder would reject it.
func tryEncodeFrame(_ frame: Frame) throws -> Data {
    var payload: Data
    let kind: UInt8
    switch frame {
    case let .json(bytes):
        kind = frameKindJSON
        payload = bytes
    case let .audio(tNs, samples):
        kind = frameKindAudio
        payload = Data(capacity: 8 + samples.count * 2)
        withUnsafeBytes(of: tNs.bigEndian) { payload.append(contentsOf: $0) }
        samples.withUnsafeBufferPointer { buf in
            for s in buf { withUnsafeBytes(of: s.littleEndian) { payload.append(contentsOf: $0) } }
        }
    }
    let len = 1 + payload.count
    guard len <= maxFrame else { throw FrameError.tooLarge(len) }
    var out = Data(capacity: 4 + len)
    withUnsafeBytes(of: UInt32(len).bigEndian) { out.append(contentsOf: $0) }
    out.append(kind)
    out.append(payload)
    return out
}

/// Encodes a frame, header included. Traps on a frame over `maxFrame`; use `tryEncodeFrame` for
/// data whose size is not bounded (OCR results).
func encodeFrame(_ frame: Frame) -> Data {
    do {
        return try tryEncodeFrame(frame)
    } catch {
        preconditionFailure("frame exceeds maxFrame; use tryEncodeFrame")
    }
}

/// Incremental decoder: `push` bytes as they arrive, then drain with `next()`.
/// After a throw the stream is out of sync and the connection should be dropped.
struct FrameDecoder {
    private var buf: [UInt8] = []
    private var start = 0

    init() {}

    mutating func push(_ data: Data) {
        buf.append(contentsOf: data)
    }

    /// Returns nil until a whole frame is buffered. An oversized header is rejected as soon as
    /// its 4 length bytes arrive, before any payload is buffered.
    mutating func next() throws -> Frame? {
        let available = buf.count - start
        guard available >= 4 else {
            compact()
            return nil
        }
        let len = Int(buf[start]) << 24 | Int(buf[start + 1]) << 16 | Int(buf[start + 2]) << 8 | Int(buf[start + 3])
        if len > maxFrame { throw FrameError.tooLarge(len) }
        if len == 0 { throw FrameError.unknownKind(0) }
        guard available >= 4 + len else {
            compact()
            return nil
        }
        let kind = buf[start + 4]
        let p0 = start + 5
        let p1 = start + 4 + len
        let frame: Frame
        switch kind {
        case frameKindJSON:
            frame = .json(Data(buf[p0..<p1]))
        case frameKindAudio:
            let n = p1 - p0
            guard n >= 8, (n - 8) % 2 == 0 else { throw FrameError.badAudio }
            var t: UInt64 = 0
            for i in 0..<8 { t = t << 8 | UInt64(buf[p0 + i]) }
            var samples = [Int16]()
            samples.reserveCapacity((n - 8) / 2)
            var i = p0 + 8
            while i < p1 {
                samples.append(Int16(bitPattern: UInt16(buf[i]) | UInt16(buf[i + 1]) << 8))
                i += 2
            }
            frame = .audio(tNs: t, samples: samples)
        default:
            throw FrameError.unknownKind(kind)
        }
        start = p1
        return frame
    }

    /// Drops consumed bytes once they are most of the buffer, so a long stream stays O(n).
    private mutating func compact() {
        if start > 0 && start * 2 >= buf.count {
            buf.removeFirst(start)
            start = 0
        }
    }
}

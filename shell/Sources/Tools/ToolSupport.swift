import Foundation

// The pure parts of the e2e tools (frontmost-sampler, key-poster): argument parsing, the
// sampler's line format and the key mapping. Not part of the app: shell/Makefile builds
// Sources/Tools/ only into the tools (make -C shell tools) and their tests (make -C shell tools-test).

struct ToolUsageError: Error, Equatable, CustomStringConvertible {
    let description: String
}

// MARK: - frontmost-sampler

let samplerUsage = "usage: frontmost-sampler [--interval-ms N] --duration-ms N"

struct SamplerOptions: Equatable {
    let intervalMs: Int
    let durationMs: Int
}

/// `[--interval-ms N] --duration-ms N`, both whole milliseconds of at least 1. The interval
/// defaults to 10 ms.
func parseSamplerArgs(_ args: [String]) throws -> SamplerOptions {
    var interval = 10
    var duration: Int?
    var rest = args[...]
    while let flag = rest.popFirst() {
        switch flag {
        case "--interval-ms": interval = try positive(rest.popFirst(), flag, usage: samplerUsage)
        case "--duration-ms": duration = try positive(rest.popFirst(), flag, usage: samplerUsage)
        default: throw ToolUsageError(description: "unknown argument \(flag)\n\(samplerUsage)")
        }
    }
    guard let duration else { throw ToolUsageError(description: "--duration-ms is required\n\(samplerUsage)") }
    return SamplerOptions(intervalMs: interval, durationMs: duration)
}

/// One sampler line: `{t_ns} {bundle_id}`, with `-` when no app is frontmost.
func sampleLine(tNs: UInt64, bundleId: String?) -> String {
    let id = (bundleId?.isEmpty ?? true) ? "-" : bundleId!
    return "\(tNs) \(id)"
}

/// Says which samples to print: the first one, then each change.
struct ChangeTracker {
    private var seen = false
    private var last: String?

    /// True when `bundleId` is the first sample or differs from the one before.
    mutating func observe(_ bundleId: String?) -> Bool {
        defer { seen = true; last = bundleId }
        return !seen || bundleId != last
    }
}

// MARK: - key-poster

let keyPosterUsage = """
usage: key-poster esc-esc [--gap-ms N] --expect-frontmost BUNDLE_ID
       key-poster type TEXT [--interval-ms N] --expect-frontmost BUNDLE_ID
Posts only while BUNDLE_ID is the frontmost app, and stops the moment it is not.
"""

enum KeyCommand: Equatable {
    /// Esc, `gapMs` of quiet, Esc.
    case escEsc(gapMs: Int, expectFrontmost: String)
    /// `text`, one character every `intervalMs`.
    case type(text: String, intervalMs: Int, expectFrontmost: String)
}

/// `esc-esc [--gap-ms N]` (default 120) or `type TEXT [--interval-ms N]` (default 30), each
/// with the required `--expect-frontmost BUNDLE_ID`: the tool never posts a key without
/// knowing which app is meant to get it.
func parseKeyPosterArgs(_ args: [String]) throws -> KeyCommand {
    var rest = args[...]
    guard let verb = rest.popFirst(), verb == "esc-esc" || verb == "type" else {
        throw ToolUsageError(description: keyPosterUsage)
    }
    var gap = 120
    var interval = 30
    var expect: String?
    var text: String?
    while let arg = rest.popFirst() {
        switch arg {
        case "--gap-ms" where verb == "esc-esc":
            gap = try nonNegative(rest.popFirst(), arg, usage: keyPosterUsage)
        case "--interval-ms" where verb == "type":
            interval = try nonNegative(rest.popFirst(), arg, usage: keyPosterUsage)
        case "--expect-frontmost":
            guard let id = rest.popFirst(), !id.isEmpty, !id.hasPrefix("--") else {
                throw ToolUsageError(description: "--expect-frontmost needs a bundle id\n\(keyPosterUsage)")
            }
            expect = id
        default:
            guard verb == "type", text == nil, !arg.hasPrefix("--") else {
                throw ToolUsageError(description: "unexpected argument \(arg)\n\(keyPosterUsage)")
            }
            text = arg
        }
    }
    guard let expect else {
        throw ToolUsageError(description: "--expect-frontmost is required\n\(keyPosterUsage)")
    }
    if verb == "esc-esc" { return .escEsc(gapMs: gap, expectFrontmost: expect) }
    guard let text, !text.isEmpty else { throw ToolUsageError(description: "type needs some text\n\(keyPosterUsage)") }
    return .type(text: text, intervalMs: interval, expectFrontmost: expect)
}

/// Virtual keycodes (kVK_Escape, kVK_Return, kVK_Tab).
let escKeycode: UInt16 = 53
let returnKeycode: UInt16 = 36
let tabKeycode: UInt16 = 48

/// One key press: a character as its UTF-16 units, or a key by its keycode.
enum KeyStroke: Equatable {
    case unicode([UInt16])
    case keycode(UInt16)
}

/// One stroke per character as the user sees it: Return and Tab by keycode, anything else
/// (accents and emoji included) as its UTF-16 units.
func keyStrokes(for text: String) -> [KeyStroke] {
    text.map { ch in
        switch ch {
        case "\n", "\r\n", "\r": return .keycode(returnKeycode)
        case "\t": return .keycode(tabKeycode)
        default: return .unicode(Array(String(ch).utf16))
        }
    }
}

// MARK: - helpers

private func positive(_ raw: String?, _ flag: String, usage: String) throws -> Int {
    let n = try nonNegative(raw, flag, usage: usage)
    guard n >= 1 else { throw ToolUsageError(description: "\(flag) must be at least 1\n\(usage)") }
    return n
}

private func nonNegative(_ raw: String?, _ flag: String, usage: String) throws -> Int {
    guard let raw, let n = Int(raw), n >= 0 else {
        throw ToolUsageError(description: "\(flag) needs a whole number of milliseconds\n\(usage)")
    }
    return n
}

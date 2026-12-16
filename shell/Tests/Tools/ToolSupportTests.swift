import Foundation

// The e2e tools' pure parts: argument parsing, the sampler's line format and the key mapping.
// Built into shell/build/tools-tests with Sources/Tools/ToolSupport.swift (make -C shell tools-test).

func toolSupportTests() {
    test("sampler args: interval and duration") {
        expectEqual(try parseSamplerArgs(["--interval-ms", "10", "--duration-ms", "5000"]),
                    SamplerOptions(intervalMs: 10, durationMs: 5000))
        expectEqual(try parseSamplerArgs(["--duration-ms", "250"]),
                    SamplerOptions(intervalMs: 10, durationMs: 250), "the interval defaults to 10 ms")
    }

    test("sampler args: bad input is a usage error") {
        for bad in [[], ["--interval-ms", "10"], ["--duration-ms"], ["--duration-ms", "x"],
                    ["--duration-ms", "0"], ["--interval-ms", "0", "--duration-ms", "5"],
                    ["--duration-ms", "5", "--verbose"], ["--duration-ms", "-5"]] {
            expect((try? parseSamplerArgs(bad)) == nil, "\(bad) should be refused")
        }
    }

    test("sample lines: time, one space, bundle id or a dash") {
        expectEqual(sampleLine(tNs: 123, bundleId: "com.apple.Stickies"), "123 com.apple.Stickies")
        expectEqual(sampleLine(tNs: 7, bundleId: nil), "7 -")
        expectEqual(sampleLine(tNs: 7, bundleId: ""), "7 -")
    }

    test("change tracker: the first sample, then only changes") {
        var t = ChangeTracker()
        expect(t.observe("com.apple.Stickies"), "the first sample is printed")
        expect(!t.observe("com.apple.Stickies"), "no change, no line")
        expect(t.observe("com.apple.TextEdit"), "a change")
        expect(t.observe(nil), "no frontmost app is a change")
        expect(!t.observe(nil), "still none")
        var u = ChangeTracker()
        expect(u.observe(nil), "a first sample of no app is printed too")
    }

    test("key-poster args: esc-esc") {
        expectEqual(try parseKeyPosterArgs(["esc-esc", "--gap-ms", "120", "--expect-frontmost", "com.apple.Stickies"]),
                    .escEsc(gapMs: 120, expectFrontmost: "com.apple.Stickies"))
        expectEqual(try parseKeyPosterArgs(["esc-esc", "--expect-frontmost", "com.apple.Stickies"]),
                    .escEsc(gapMs: 120, expectFrontmost: "com.apple.Stickies"), "the gap defaults to 120 ms")
    }

    test("key-poster args: type") {
        expectEqual(try parseKeyPosterArgs(["type", "hello there", "--expect-frontmost", "com.apple.Stickies"]),
                    .type(text: "hello there", intervalMs: 30, expectFrontmost: "com.apple.Stickies"))
        expectEqual(try parseKeyPosterArgs(["type", "--interval-ms", "5", "--expect-frontmost", "x.y", "hi"]),
                    .type(text: "hi", intervalMs: 5, expectFrontmost: "x.y"), "flags may come first")
    }

    test("key-poster args: never without the app it may type into") {
        for bad in [[], ["esc-esc"], ["type", "hi"], ["type", "--expect-frontmost", "x.y"],
                    ["type", "", "--expect-frontmost", "x.y"], ["press", "--expect-frontmost", "x.y"],
                    ["esc-esc", "--gap-ms", "-1", "--expect-frontmost", "x.y"],
                    ["type", "a", "b", "--expect-frontmost", "x.y"],
                    ["esc-esc", "--expect-frontmost"]] {
            expect((try? parseKeyPosterArgs(bad)) == nil, "\(bad) should be refused")
        }
    }

    test("key strokes: one per character, Return and Tab by keycode") {
        expectEqual(keyStrokes(for: "ab"), [.unicode([97]), .unicode([98])])
        expectEqual(keyStrokes(for: "a\nb\t"), [.unicode([97]), .keycode(returnKeycode), .unicode([98]), .keycode(tabKeycode)])
        expectEqual(keyStrokes(for: "é"), [.unicode(Array("é".utf16))], "a composed character is one stroke")
        expectEqual(keyStrokes(for: "👋"), [.unicode(Array("👋".utf16))], "a surrogate pair is one stroke")
        expectEqual(escKeycode, 53)
    }
}

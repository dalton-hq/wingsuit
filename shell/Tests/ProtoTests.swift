import Foundation

// The Swift mirror of crates/proto must round-trip every shared fixture, so the two sides cannot drift.

private let fixturesDir = repoRoot.appendingPathComponent("proto/fixtures")

private func fixtureFiles(_ side: String) throws -> [URL] {
    try FileManager.default
        .contentsOfDirectory(at: fixturesDir.appendingPathComponent(side), includingPropertiesForKeys: nil)
        .filter { $0.pathExtension == "json" }
        .sorted { $0.lastPathComponent < $1.lastPathComponent }
}

private func jsonDict(_ data: Data) -> NSDictionary? {
    (try? JSONSerialization.jsonObject(with: data)) as? NSDictionary
}

/// Decodes `data` as `T`, re-encodes it, and returns the re-encoded bytes.
private func reencode<T: Codable>(_: T.Type, _ data: Data) throws -> Data {
    try ProtoCoding.encode(try ProtoCoding.decode(T.self, from: data))
}

/// Decodes every value of a unit enum and re-encodes it. Returns (allCases.count, re-encoded strings).
private func enumRoundtrip<E: Codable & CaseIterable>(_: E.Type) -> ([String]) throws -> (Int, [String]) {
    { values in
        let decoded = try JSONDecoder().decode([E].self, from: JSONSerialization.data(withJSONObject: values))
        let back = try JSONSerialization.jsonObject(with: JSONEncoder().encode(decoded)) as? [String] ?? []
        return (E.allCases.count, back)
    }
}

/// Runs the main run loop until `done()` is true or `timeout` seconds pass.
func spinMain(timeout: TimeInterval, until done: () -> Bool) {
    let deadline = Date().addingTimeInterval(timeout)
    while !done() && Date() < deadline {
        RunLoop.main.run(until: Date().addingTimeInterval(0.01))
    }
}

func protoTests() {
    test("every rust fixture decodes and re-encodes equal") {
        for side in ["shell", "core"] {
            let files = try fixtureFiles(side)
            expect(!files.isEmpty, "no fixtures in proto/fixtures/\(side)")
            for file in files {
                let data = try Data(contentsOf: file)
                do {
                    let back = side == "shell" ? try reencode(ShellMsg.self, data) : try reencode(CoreMsg.self, data)
                    let original = jsonDict(data)
                    let roundtripped = jsonDict(back)
                    expect(original != nil && original == roundtripped,
                           "\(side)/\(file.lastPathComponent) re-encoded as \(String(decoding: back, as: UTF8.self))")
                } catch {
                    expect(false, "\(side)/\(file.lastPathComponent): \(error)")
                }
            }
        }
    }

    test("fixtures cover every message type and mark kind") {
        var shellTypes = Set<String>(), coreTypes = Set<String>(), markKinds = Set<String>()
        for file in try fixtureFiles("shell") {
            shellTypes.insert(try ProtoCoding.decode(ShellMsg.self, from: Data(contentsOf: file)).typeName)
        }
        for file in try fixtureFiles("core") {
            let msg = try ProtoCoding.decode(CoreMsg.self, from: Data(contentsOf: file))
            coreTypes.insert(msg.typeName)
            if case let .overlayDraw(_, mark, _) = msg { markKinds.insert(mark.kindName) }
        }
        expectEqual(shellTypes, Set(ShellMsg.allTypeNames))
        expectEqual(coreTypes, Set(CoreMsg.allTypeNames))
        expectEqual(markKinds, Set(Mark.allKindNames))
    }

    test("fixture fields land in the right swift fields") {
        let hotkey = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/hotkey.json")))
        expectEqual(hotkey, .hotkey(action: .pttDown, tNs: 47_650_000_000))
        let stop = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/ui.stop.json")))
        expectEqual(stop, .uiStop(agent: nil, tNs: 58_400_000_000))
        let bar = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/bar.state.json")))
        expectEqual(bar, .bar(BarState(
            kind: .confirm, text: "Sending in 3 s", detail: "Say stop to cancel",
            agents: [AgentDot(agent: "A", state: .confirm), AgentDot(agent: "B", state: .working)],
            button: .stop, countdownMs: 3000)))
        let finalize = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/stt.finalize.json")))
        expectEqual(finalize, .sttFinalize(utterance: 7, throughNs: 58_412_000_000))
        let badges = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/overlay.draw-badges.json")))
        guard case let .overlayDraw(_, .badges(badgesAgent, _, _, _, _), _) = badges else {
            return expect(false, "not badges: \(badges)")
        }
        expectEqual(badgesAgent, "A")
        let confirm = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/overlay.draw-confirm.json")))
        guard case let .overlayDraw(_, .confirm(confirmAgent, _, _, _, countdown), _) = confirm else {
            return expect(false, "not a confirm: \(confirm)")
        }
        expectEqual(confirmAgent, "A")
        expectEqual(countdown, 3000)
        let report = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/doctor.report.json")))
        guard case let .doctor(checks) = report else { return expect(false, "not a doctor report: \(report)") }
        expectEqual(checks.map(\.id), ["cua_driver", "anthropic"])
        expectEqual(checks[0].fix, nil)
        expectEqual(checks[1].required, false)
        expectEqual(checks[1].fix, "Optional: run ant auth login, or set ANTHROPIC_API_KEY.")
        let request = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/doctor.request.json")))
        expectEqual(request, .doctorRequest)
    }

    test("none encodes as explicit null") {
        let data = try ProtoCoding.encode(ShellMsg.uiStop(agent: nil, tNs: 1))
        let dict = jsonDict(data)
        expect(dict?["agent"] is NSNull, "agent should be null in \(String(decoding: data, as: UTF8.self))")
        let clear = jsonDict(try ProtoCoding.encode(CoreMsg.overlayClear(id: nil)))
        expect(clear?["id"] is NSNull, "id should be null")
    }

    test("settings values keep integers integral") {
        let data = try ProtoCoding.encode(ShellMsg.settingsSet(key: "safety.countdown_ms", value: .int(3000)))
        let text = String(decoding: data, as: UTF8.self)
        expect(text.contains("\"value\":3000") && !text.contains("3000.0"), text)
        let threshold = try ProtoCoding.encode(ShellMsg.settingsSet(key: "safety.ask_threshold", value: .double(0.45)))
        expect(String(decoding: threshold, as: UTF8.self).contains("0.45"), "0.45 kept")
    }

    test("every unit enum value roundtrips") {
        let data = try Data(contentsOf: fixturesDir.appendingPathComponent("enums.json"))
        let enums = try JSONSerialization.jsonObject(with: data) as? [String: [String]] ?? [:]
        let checks: [String: ([String]) throws -> (Int, [String])] = [
            "HotkeyAction": enumRoundtrip(HotkeyAction.self),
            "ActivityKind": enumRoundtrip(ActivityKind.self),
            "StuckReply": enumRoundtrip(StuckReply.self),
            "BarKind": enumRoundtrip(BarKind.self),
            "BarButton": enumRoundtrip(BarButton.self),
            "AgentState": enumRoundtrip(AgentState.self),
            "StepStatus": enumRoundtrip(StepStatus.self),
        ]
        expectEqual(Set(enums.keys), Set(checks.keys))
        for (name, values) in enums.sorted(by: { $0.key < $1.key }) {
            guard let check = checks[name] else { continue }
            let (count, back) = try check(values)
            expectEqual(back, values)
            expect(count == values.count, "\(name): \(count) Swift cases, \(values.count) in enums.json")
        }
    }

    test("frame codec matches rust layout") {
        let audio = encodeFrame(.audio(tNs: 42, samples: [1, -2]))
        expectEqual([UInt8](audio), [0x00, 0x00, 0x00, 0x0d, 0x02,
                                     0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2a,
                                     0x01, 0x00, 0xfe, 0xff])
        let json = encodeFrame(.json(Data("{}".utf8)))
        expectEqual([UInt8](json), [0x00, 0x00, 0x00, 0x03, 0x01, 0x7b, 0x7d])
    }

    test("decoder handles split input") {
        let speak = Data(#"{"type":"speak","text":"hi"}"#.utf8)
        let bytes = encodeFrame(.json(speak)) + encodeFrame(.audio(tNs: 7, samples: [100, -100, 32767]))
        var decoder = FrameDecoder()
        var frames: [Frame] = []
        for byte in bytes {
            decoder.push(Data([byte]))
            while let frame = try decoder.next() { frames.append(frame) }
        }
        expectEqual(frames, [.json(speak), .audio(tNs: 7, samples: [100, -100, 32767])])
        expectEqual(try decoder.next(), nil)
    }

    test("decoder takes many frames from one push") {
        var decoder = FrameDecoder()
        var bytes = Data()
        for i in 0..<100 { bytes += encodeFrame(.audio(tNs: UInt64(i), samples: [Int16(i)])) }
        decoder.push(bytes)
        var n: UInt64 = 0
        while let frame = try decoder.next() {
            expectEqual(frame, .audio(tNs: n, samples: [Int16(n)]))
            n += 1
        }
        expectEqual(n, 100)
    }

    test("decoder rejects bad frames") {
        func fails(_ bytes: [UInt8], _ expected: FrameError) {
            var decoder = FrameDecoder()
            decoder.push(Data(bytes))
            do {
                _ = try decoder.next()
                expect(false, "\(bytes) decoded, expected \(expected)")
            } catch let error as FrameError {
                expectEqual(error, expected)
            } catch {
                expect(false, "unexpected \(error)")
            }
        }
        fails([0x00, 0x10, 0x00, 0x01], .tooLarge(0x0010_0001))  // header alone is enough
        fails([0x00, 0x00, 0x00, 0x00], .unknownKind(0))
        fails([0x00, 0x00, 0x00, 0x01, 0x09], .unknownKind(9))
        fails([0x00, 0x00, 0x00, 0x04, 0x02, 0x00, 0x00, 0x00], .badAudio)  // shorter than t_ns
        fails([0x00, 0x00, 0x00, 0x0a, 0x02, 0, 0, 0, 0, 0, 0, 0, 1, 0x05], .badAudio)  // odd sample bytes
    }

    test("encoder refuses frames over MAX_FRAME") {
        do {
            _ = try tryEncodeFrame(.json(Data(count: maxFrame)))
            expect(false, "oversized frame encoded")
        } catch let error as FrameError {
            expectEqual(error, .tooLarge(maxFrame + 1))
        }
        expectEqual(try tryEncodeFrame(.json(Data(count: maxFrame - 1))).count, 4 + maxFrame)
    }

    test("nowNs is CLOCK_UPTIME_RAW") {
        let a = nowNs()
        let raw = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        let b = nowNs()
        expect(a <= raw && raw <= b, "\(a) <= \(raw) <= \(b)")
        var tb = mach_timebase_info_data_t()
        mach_timebase_info(&tb)
        expectEqual(hostTimeToNs(1_000), 1_000 * UInt64(tb.numer) / UInt64(tb.denom))
    }

    coreConnectionTests()
}

// MARK: - CoreConnection against a real Unix socket in a temp dir (no network)

/// A one-client Unix socket server for tests. Accepts one connection, records frames, can send frames.
private final class TestCoreServer {
    let path: String
    private var listenFd: Int32 = -1
    private var clientFd: Int32 = -1
    private let lock = NSLock()
    private var _received: [Frame] = []
    var received: [Frame] { lock.lock(); defer { lock.unlock() }; return _received }
    var accepted: Bool { lock.lock(); defer { lock.unlock() }; return clientFd >= 0 }

    init(path: String) throws {
        self.path = path
        unlink(path)
        listenFd = socket(AF_UNIX, SOCK_STREAM, 0)
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            let bytes = Array(path.utf8)
            for (i, b) in bytes.enumerated() { raw[i] = b }
        }
        let size = socklen_t(MemoryLayout<sockaddr_un>.size)
        let bound = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(listenFd, $0, size) }
        }
        guard bound == 0, listen(listenFd, 1) == 0 else { throw POSIXError(.EADDRINUSE) }
        let fd = listenFd
        Thread {
            let client = accept(fd, nil, nil)
            guard client >= 0 else { return }
            self.lock.lock(); self.clientFd = client; self.lock.unlock()
            var decoder = FrameDecoder()
            var buf = [UInt8](repeating: 0, count: 4096)
            while true {
                let n = read(client, &buf, buf.count)
                if n <= 0 { return }
                decoder.push(Data(buf[0..<n]))
                while let frame = try? decoder.next() {
                    self.lock.lock(); self._received.append(frame); self.lock.unlock()
                }
            }
        }.start()
    }

    func send(_ msg: CoreMsg) throws {
        let frame = encodeFrame(.json(try ProtoCoding.encode(msg)))
        lock.lock(); let fd = clientFd; lock.unlock()
        _ = frame.withUnsafeBytes { write(fd, $0.baseAddress, frame.count) }
    }

    /// Drops the client, as if the core quit.
    func dropClient() {
        lock.lock(); let fd = clientFd; clientFd = -1; lock.unlock()
        if fd >= 0 { shutdown(fd, SHUT_RDWR); Darwin.close(fd) }
    }

    func stop() {
        dropClient()
        if listenFd >= 0 { Darwin.close(listenFd) }
        unlink(path)
    }
}

private func tempSocketPath(_ name: String) -> String {
    let dir = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("ws-\(getpid())")
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    return dir.appendingPathComponent(name).path
}

private func coreConnectionTests() {
    test("core connection says hello and delivers core messages on main") {
        let path = tempSocketPath("a.sock")
        let server = try TestCoreServer(path: path)
        defer { server.stop() }
        let conn = CoreConnection(socketPath: path, appVersion: "9.9.9")
        var messages: [CoreMsg] = []
        var states: [Bool] = []
        var onMain = true
        conn.onMessage = { messages.append($0); onMain = onMain && Thread.isMainThread }
        conn.onState = { states.append($0); onMain = onMain && Thread.isMainThread }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 3) { !server.received.isEmpty }
        guard case let .json(hello)? = server.received.first else {
            expect(false, "no hello frame; got \(server.received)")
            return
        }
        expectEqual(try ProtoCoding.decode(ShellMsg.self, from: hello),
                    .hello(protocol: protocolVersion, appVersion: "9.9.9"))
        try server.send(.speak(text: "hi"))
        spinMain(timeout: 3) { !messages.isEmpty }
        expectEqual(messages, [.speak(text: "hi")])
        expectEqual(states, [true])
        expect(onMain, "callbacks must run on the main queue")

        conn.send(.userTyped(text: "also cc Priya", tNs: 5))
        conn.sendAudio(tNs: 42, samples: [1, -2])
        spinMain(timeout: 3) { server.received.count >= 3 }
        let rest = Array(server.received.dropFirst())
        expectEqual(rest.count, 2)
        if rest.count == 2, case let .json(typed) = rest[0] {
            expectEqual(try ProtoCoding.decode(ShellMsg.self, from: typed), .userTyped(text: "also cc Priya", tNs: 5))
            expectEqual(rest[1], .audio(tNs: 42, samples: [1, -2]))
        }
    }

    test("core connection retries until the core is up, and after it drops") {
        let path = tempSocketPath("b.sock")
        unlink(path)
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        var states: [Bool] = []
        conn.onState = { states.append($0) }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 0.7) { false }  // nothing is listening yet
        expectEqual(states, [])
        expect(!conn.isConnected, "not connected without a server")
        var server = try TestCoreServer(path: path)
        spinMain(timeout: 3) { states == [true] }
        expectEqual(states, [true])
        server.stop()
        spinMain(timeout: 3) { states == [true, false] }
        expectEqual(states, [true, false])
        server = try TestCoreServer(path: path)
        defer { server.stop() }
        spinMain(timeout: 3) { states == [true, false, true] }
        expectEqual(states, [true, false, true])
    }

    test("a socket path longer than sun_path fails clearly") {
        let long = "/tmp/" + String(repeating: "x", count: 120) + ".sock"
        do {
            try CoreConnection.validate(socketPath: long)
            expect(false, "long path accepted")
        } catch let error as CoreConnectionError {
            expectEqual(error, .pathTooLong(long.utf8.count))
        }
        try CoreConnection.validate(socketPath: tempSocketPath("ok.sock"))
    }

    test("core is launched as wingsuit-core run --socket <path>") {
        expectEqual(CoreLauncher.arguments(socketPath: "/s/core.sock"), ["run", "--socket", "/s/core.sock"])
        let exe = URL(fileURLWithPath: "/Applications/Wingsuit.app/Contents/MacOS/Wingsuit")
        expectEqual(CoreLauncher.coreURL(nextTo: exe).path, "/Applications/Wingsuit.app/Contents/MacOS/wingsuit-core")
    }

    test("default socket path is under Application Support, or WINGSUIT_HOME") {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        expectEqual(Paths.socketPath(environment: [:]), home + "/Library/Application Support/Wingsuit/core.sock")
        expectEqual(Paths.socketPath(environment: ["WINGSUIT_HOME": "/tmp/wh"]), "/tmp/wh/core.sock")
    }
}

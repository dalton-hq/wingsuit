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
    test("bar feedback round trips independently of punctuation, including the legacy wire format") {
        for kind in ["answer", "question", "problem"] {
            let wire = Data(#"{"type":"bar.state","kind":"waiting","text":"Please choose a day.","agents":[],"detail":null,"button":null,"countdown_ms":null,"feedback":"\#(kind)"}"#.utf8)
            let message = try ProtoCoding.decode(CoreMsg.self, from: wire)
            guard case let .bar(bar) = message else { return expect(false, "expected a bar") }
            expectEqual(bar.feedback?.rawValue, kind)
            let encoded = try ProtoCoding.encode(message)
            expectEqual(jsonDict(encoded), jsonDict(wire))
        }
        let legacy = Data(#"{"type":"bar.state","kind":"confirm","text":"Review","agents":[{"agent":"R","state":"confirm"}],"detail":null,"button":"stop","countdown_ms":4700}"#.utf8)
        let back = try reencode(CoreMsg.self, legacy)
        expectEqual(jsonDict(back), jsonDict(legacy))
    }

    test("foreground requests round trip as explicit one-use UInt64 identifiers") {
        let bar = Data(#"{"type":"bar.state","kind":"paused","text":"Use the screen?","agents":[{"agent":"B","state":"paused"}],"detail":null,"button":"resume","countdown_ms":null,"borrow_id":18446744073709551615}"#.utf8)
        let back = try reencode(CoreMsg.self, bar)
        expectEqual(jsonDict(back), jsonDict(bar))
        let request = Data(#"{"type":"ui.allow_foreground","agent":"B","borrow_id":18446744073709551615}"#.utf8)
        let encoded = try reencode(ShellMsg.self, request)
        expectEqual(jsonDict(encoded), jsonDict(request))
        for bad in [#"{"type":"ui.allow_foreground","agent":"B"}"#,
                    #"{"type":"ui.allow_foreground","agent":"B","borrow_id":-1}"#] {
            expect((try? ProtoCoding.decode(ShellMsg.self, from: Data(bad.utf8))) == nil, "reject \(bad)")
        }
    }

    test("retry model targets the waiting agent") {
        let request = Data(#"{"type":"ui.retry_model","agent":"A"}"#.utf8)
        let back = try reencode(ShellMsg.self, request)
        expectEqual(jsonDict(back), jsonDict(request))
    }

    test("ui.resume keeps the optional paused_only guard across the wire") {
        let request = Data(#"{"type":"ui.resume","agent":"B","paused_only":true}"#.utf8)
        let back = try reencode(ShellMsg.self, request)
        expectEqual(jsonDict(back), jsonDict(request))
    }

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

    test("badges carry their options by name, and leave them off the wire when there are none") {
        let listed = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/overlay.draw-badges-options.json")))
        guard case let .overlayDraw(_, .badges(_, badges, _, _, anchor, options), _) = listed else {
            return expect(false, "not badges: \(listed)")
        }
        expectEqual(options, ["Notion", "Motion"])
        expectEqual(badges.map(\.n), [1, 2])
        expectEqual(anchor, Rect(x: 0, y: 0, w: 0, h: 0))
        let plain = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/overlay.draw-badges.json")))
        guard case let .overlayDraw(_, .badges(_, _, _, _, _, none), _) = plain else {
            return expect(false, "not badges: \(plain)")
        }
        expectEqual(none, [])
        let encoded = jsonDict(try ProtoCoding.encode(plain))
        let mark = encoded?["mark"] as? NSDictionary
        expect(mark?["options"] == nil, "no options key: \(String(describing: mark))")
    }

    test("a panel says when typed text changes the running task, and leaves it off the wire when not") {
        let changing = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/panel.update-changes_task.json")))
        guard case let .panel(on) = changing else { return expect(false, "not a panel: \(changing)") }
        expectEqual(on.changesTask, true)
        expectEqual(on.agents.first?.goal, "Adjust the font")
        let plain = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/panel.update.json")))
        guard case let .panel(off) = plain else { return expect(false, "not a panel: \(plain)") }
        expectEqual(off.agents.first?.goal, nil)
        expectEqual(off.changesTask, false)
        let encoded = jsonDict(try ProtoCoding.encode(plain))
        expect(encoded?["changes_task"] == nil, "changes_task on the wire: \(String(describing: encoded))")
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
        let engine = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/stt.engine.json")))
        expectEqual(engine, .sttEngine(engine: .voxtral))
        let apple = jsonDict(try ProtoCoding.encode(CoreMsg.sttEngine(engine: .apple)))
        expect(apple == ["type": "stt.engine", "engine": "apple"] as NSDictionary, "\(String(describing: apple))")
        let badges = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/overlay.draw-badges.json")))
        guard case let .overlayDraw(_, .badges(badgesAgent, _, _, _, _, _), _) = badges else {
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
        // No credentials is a warning, as the core sends it: ok, with a fix.
        expectEqual(checks[1].ok, true)
        expectEqual(checks[1].fix, "Optional: run ant auth login, or set ANTHROPIC_API_KEY.")
        let request = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/doctor.request.json")))
        expectEqual(request, .doctorRequest)
        let intent = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/ui.intent.json")))
        expectEqual(intent, .uiIntent(kind: .panelOpen, tNs: 47_640_000_000))
        let typing = jsonDict(try ProtoCoding.encode(ShellMsg.uiIntent(kind: .panelTyping, tNs: 5)))
        expect(typing == ["type": "ui.intent", "kind": "panel_typing", "t_ns": 5] as NSDictionary,
               "\(String(describing: typing))")
        let closed = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/mic.closed.json")))
        expectEqual(closed, .micClosed(tNs: 47_641_000_000))
        let closedWire = jsonDict(try ProtoCoding.encode(ShellMsg.micClosed(tNs: 5)))
        expect(closedWire == ["type": "mic.closed", "t_ns": 5] as NSDictionary,
               "\(String(describing: closedWire))")
        let models = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/models.request.json")))
        expectEqual(models, .modelsRequest(id: 3))
        let local = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/models.use_local.json")))
        expectEqual(local, .modelsUseLocal(current: "qwen3.5:4b", model: "qwen3.5:2b-q4_K_M"))
        expectEqual(ConnectionNotice.bar(after: local, delivered: false, userInitiated: true)?.text,
                    ConnectionNotice.notConnected)
        let modelsWire = jsonDict(try ProtoCoding.encode(ShellMsg.modelsRequest(id: 9)))
        expect(modelsWire == ["type": "models.request", "id": 9] as NSDictionary,
               "\(String(describing: modelsWire))")
        let modelsReport = try ProtoCoding.decode(
            CoreMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("core/models.report.json")))
        expectEqual(modelsReport, .modelsReport(ModelsReport(
            id: 3, claude: .ready, ollamaRunning: true,
            ollamaModels: [OllamaModel(name: "qwen3.5:9b", vision: true),
                           OllamaModel(name: "hf.co/prithivMLmods/Holo-3.1-9B-GGUF:Q4_K_M", vision: true)],
            providers: [
                CloudProvider(name: "openrouter", label: "OpenRouter", keysURL: "https://openrouter.ai/settings/keys",
                              state: .ready,
                              models: [CloudModel(id: "google/gemini-3.5-flash", name: "Google: Gemini 3.5 Flash",
                                                  vision: true)]),
                // The state belongs to this account alone.
                CloudProvider(name: "openrouter#abc", label: "OpenRouter", keysURL: "https://openrouter.ai/settings/keys",
                              state: .failed, models: [], account: "Work"),
                CloudProvider(name: "xai", label: "xAI Grok", keysURL: "https://console.x.ai", state: .noKey, models: []),
            ])))
        let signedOut = jsonDict(try ProtoCoding.encode(CoreMsg.modelsReport(ModelsReport(
            id: 4, claude: .signedOut, ollamaRunning: false, ollamaModels: []))))
        expect(signedOut == ["type": "models.report", "id": 4, "claude": "signed_out",
                             "ollama_running": false, "ollama_models": [] as NSArray,
                             "providers": [] as NSArray] as NSDictionary,
               "\(String(describing: signedOut))")
        // An older core's report, without providers, still reads.
        let older = try ProtoCoding.decode(CoreMsg.self, from: Data(
            #"{"type":"models.report","id":1,"claude":"ready","ollama_running":false,"ollama_models":[]}"#.utf8))
        expectEqual(older, .modelsReport(ModelsReport(id: 1, claude: .ready, ollamaRunning: false, ollamaModels: [])))
        let key = try ProtoCoding.decode(
            ShellMsg.self, from: Data(contentsOf: fixturesDir.appendingPathComponent("shell/keys.set.json")))
        expectEqual(key, .keysSet(provider: "openrouter#abc", key: "sk-or-example", label: "Work"))
        // A core that ignores unknown fields must never confuse rename with removal.
        let rename = jsonDict(try ProtoCoding.encode(ShellMsg.keysRename(provider: "xai", label: "Work")))
        expectEqual(rename?["type"] as? String, "keys.rename")
        expect(rename?["key"] == nil, "a rename has no key field")
        let removed = jsonDict(try ProtoCoding.encode(ShellMsg.keysSet(provider: "xai", key: nil)))
        expect(removed?["key"] is NSNull, "a removed key is an explicit null")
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
        let fraction = try ProtoCoding.encode(ShellMsg.settingsSet(key: "bar.some_fraction", value: .double(0.45)))
        expect(String(decoding: fraction, as: UTF8.self).contains("0.45"), "0.45 kept")
    }

    test("every unit enum value roundtrips") {
        let data = try Data(contentsOf: fixturesDir.appendingPathComponent("enums.json"))
        let enums = try JSONSerialization.jsonObject(with: data) as? [String: [String]] ?? [:]
        let checks: [String: ([String]) throws -> (Int, [String])] = [
            "HotkeyAction": enumRoundtrip(HotkeyAction.self),
            "ActivityKind": enumRoundtrip(ActivityKind.self),
            "BarKind": enumRoundtrip(BarKind.self),
            "BarButton": enumRoundtrip(BarButton.self),
            "BarFeedback": enumRoundtrip(BarFeedback.self),
            "AgentState": enumRoundtrip(AgentState.self),
            "StepStatus": enumRoundtrip(StepStatus.self),
            "SttEngine": enumRoundtrip(SttEngine.self),
            "UiIntentKind": enumRoundtrip(UiIntentKind.self),
            "ClaudeState": enumRoundtrip(ClaudeState.self),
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

    test("a frame of exactly MAX_FRAME decodes") {
        let payload = Data(repeating: 0x20, count: maxFrame - 1)  // 1 kind byte + payload = maxFrame
        let bytes = try tryEncodeFrame(.json(payload))
        expectEqual(Array(bytes.prefix(4)), [0x00, 0x10, 0x00, 0x00])
        var decoder = FrameDecoder()
        decoder.push(bytes)
        expectEqual(try decoder.next(), .json(payload))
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

/// A core connection as the launcher sees it.
private final class FakeLink: CoreLink {
    var isConnected = false
    let socketPath = "/fake/core.sock"
}

/// A launched core: the test decides when it exits.
private final class FakeCore: CoreProcess {
    private let onExit: (Int32) -> Void
    private(set) var isRunning = true
    private(set) var terminated = false

    init(onExit: @escaping (Int32) -> Void) {
        self.onExit = onExit
    }

    func terminate() {
        terminated = true
    }

    func exit(status: Int32) {
        isRunning = false
        onExit(status)
    }
}

/// Scheduled work the test runs by hand, earliest first.
private final class FakeClock {
    private var queue: [(at: TimeInterval, id: Int, work: () -> Void)] = []
    private(set) var now: TimeInterval = 0
    private var nextId = 0
    private(set) var delays: [TimeInterval] = []
    var pending: Int { queue.count }

    func schedule(_ delay: TimeInterval, _ work: @escaping () -> Void) -> () -> Void {
        nextId += 1
        let id = nextId
        delays.append(delay)
        queue.append((now + delay, id, work))
        return { [weak self] in self?.queue.removeAll { $0.id == id } }
    }

    /// Lets `seconds` pass with nothing run.
    func pass(_ seconds: TimeInterval) {
        now += seconds
    }

    func runNext() {
        guard let i = queue.indices.min(by: { queue[$0].at < queue[$1].at }) else {
            return expect(false, "nothing scheduled")
        }
        let item = queue.remove(at: i)
        now = item.at
        item.work()
    }
}

/// A Unix socket server standing in for the core. It accepts clients one after another, records the
/// frames of the current one, greets each with `hello` (the core's handshake) and can send frames.
private final class TestCoreServer {
    let path: String
    /// The core's greeting; nil sends nothing on accept.
    let hello: CoreMsg?
    private var listenFd: Int32 = -1
    private var clientFd: Int32 = -1
    private let lock = NSLock()
    private var _received: [Frame] = []
    private var _accepts = 0
    private var _threadExited = false
    private var stopped = false
    private let exited = DispatchSemaphore(value: 0)
    private var isStopped: Bool { lock.lock(); defer { lock.unlock() }; return stopped }
    var threadExited: Bool { lock.lock(); defer { lock.unlock() }; return _threadExited }
    var received: [Frame] { lock.lock(); defer { lock.unlock() }; return _received }
    var accepted: Bool { lock.lock(); defer { lock.unlock() }; return clientFd >= 0 }
    var accepts: Int { lock.lock(); defer { lock.unlock() }; return _accepts }

    init(path: String, hello: CoreMsg? = .hello(protocol: protocolVersion, coreVersion: "test")) throws {
        self.path = path
        self.hello = hello
        unlink(path)
        listenFd = socket(AF_UNIX, SOCK_STREAM, 0)
        let bound = withAddress { bind(listenFd, $0, $1) }
        guard bound == 0, listen(listenFd, 4) == 0 else { throw POSIXError(.EADDRINUSE) }
        let fd = listenFd
        Thread { [self] in
            defer {
                lock.lock(); _threadExited = true; lock.unlock()
                exited.signal()
            }
            while !isStopped {
                let client = accept(fd, nil, nil)
                guard client >= 0 else { return }
                lock.lock()
                if stopped {
                    lock.unlock()
                    Darwin.close(client)
                    return
                }
                clientFd = client; _accepts += 1; _received = []
                lock.unlock()
                if let hello { try? sendRaw(encodeFrame(.json(ProtoCoding.encode(hello)))) }
                var decoder = FrameDecoder()
                var buf = [UInt8](repeating: 0, count: 4096)
                while true {
                    let n = read(client, &buf, buf.count)
                    if n <= 0 { break }
                    decoder.push(Data(buf[0..<n]))
                    while let frame = try? decoder.next() {
                        lock.lock(); _received.append(frame); lock.unlock()
                    }
                }
                lock.lock(); if clientFd == client { clientFd = -1 }; lock.unlock()
                Darwin.close(client)
            }
        }.start()
    }

    private func withAddress<R>(_ body: (UnsafePointer<sockaddr>, socklen_t) -> R) -> R {
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            let bytes = Array(path.utf8)
            for (i, b) in bytes.enumerated() { raw[i] = b }
        }
        return withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                body($0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
    }

    func send(_ msg: CoreMsg) throws {
        try sendRaw(encodeFrame(.json(try ProtoCoding.encode(msg))))
    }

    /// Writes raw bytes to the current client (a bad frame, for one).
    func sendRaw(_ bytes: Data) throws {
        lock.lock(); let fd = clientFd; lock.unlock()
        _ = bytes.withUnsafeBytes { write(fd, $0.baseAddress, bytes.count) }
    }

    /// The shell messages received from the current client, in order.
    func messages() -> [ShellMsg] {
        received.compactMap { frame in
            guard case let .json(data) = frame else { return nil }
            return try? ProtoCoding.decode(ShellMsg.self, from: data)
        }
    }

    /// Drops the client, as if the core quit.
    func dropClient() {
        lock.lock(); defer { lock.unlock() }  // held, so the thread can't close and free the number meanwhile
        if clientFd >= 0 { shutdown(clientFd, SHUT_RDWR) }
    }

    /// Returns once the accept thread is gone. The listening descriptor is closed only then, so the
    /// thread can never call accept on another socket that was given the same number.
    func stop() {
        guard listenFd >= 0 else { return }
        lock.lock(); stopped = true; lock.unlock()
        dropClient()  // wakes a read
        let waker = socket(AF_UNIX, SOCK_STREAM, 0)  // wakes an accept
        _ = withAddress { connect(waker, $0, $1) }
        _ = exited.wait(timeout: .now() + 2)
        expect(threadExited, "stop() returned with the accept thread still running")
        Darwin.close(waker)
        if threadExited { Darwin.close(listenFd) }  // else leak it: its number must not be reused
        listenFd = -1
        unlink(path)
    }
}

/// One directory for every test socket, removed when the connection tests end.
private let socketDir = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("ws-\(getpid())")

private func tempSocketPath(_ name: String) -> String {
    try? FileManager.default.createDirectory(at: socketDir, withIntermediateDirectories: true)
    return socketDir.appendingPathComponent(name).path
}

private func isStop(_ m: ShellMsg) -> Bool {
    if case .uiStop = m { return true }
    return false
}

private func coreConnectionTests() {
    test("the test core server's stop() returns only after its accept thread has exited") {
        // Left running, the thread would call accept on whatever reuses the listening descriptor's number.
        let idle = try TestCoreServer(path: tempSocketPath("stop-idle.sock"))
        idle.stop()
        expect(idle.threadExited, "waiting in accept")
        idle.stop()  // twice is harmless

        // With a client connected and silent, the thread is in read.
        let path = tempSocketPath("stop-busy.sock")
        let busy = try TestCoreServer(path: path)
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 3) { busy.accepted && !busy.received.isEmpty }
        busy.stop()
        expect(busy.threadExited, "reading from a client")
    }

    test("core connection says hello and delivers core messages on main") {
        let path = tempSocketPath("a.sock")
        let server = try TestCoreServer(path: path)
        defer { server.stop() }
        let conn = CoreConnection(socketPath: path, appVersion: "9.9.9")
        var messages: [CoreMsg] = []
        var states: [CoreConnection.State] = []
        var onMain = true
        conn.onMessage = { messages.append($0); onMain = onMain && Thread.isMainThread }
        conn.onState = { states.append($0); onMain = onMain && Thread.isMainThread }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 3) { !server.received.isEmpty && states == [.connected] }
        guard case let .json(hello)? = server.received.first else {
            expect(false, "no hello frame; got \(server.received)")
            return
        }
        expectEqual(try ProtoCoding.decode(ShellMsg.self, from: hello),
                    .hello(protocol: protocolVersion, appVersion: "9.9.9"))
        try server.send(.speak(text: "hi"))
        spinMain(timeout: 3) { messages.count >= 2 }
        expectEqual(messages, [.hello(protocol: protocolVersion, coreVersion: "test"), .speak(text: "hi")])
        expectEqual(states, [.connected])
        expect(onMain, "callbacks must run on the main queue")

        expect(conn.send(.userTyped(text: "also cc Priya", tNs: 5)), "sent while connected")
        expect(conn.sendAudio(tNs: 42, samples: [1, -2]), "audio sent while connected")
        spinMain(timeout: 3) { server.received.count >= 3 }
        let rest = Array(server.received.dropFirst())
        expectEqual(rest.count, 2)
        if rest.count == 2, case let .json(typed) = rest[0] {
            expectEqual(try ProtoCoding.decode(ShellMsg.self, from: typed), .userTyped(text: "also cc Priya", tNs: 5))
            expectEqual(rest[1], .audio(tNs: 42, samples: [1, -2]))
        }
    }

    test("connected means the core's hello arrived, not the socket opened") {
        let path = tempSocketPath("silent.sock")
        let server = try TestCoreServer(path: path, hello: nil)
        defer { server.stop() }
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        var states: [CoreConnection.State] = []
        conn.onState = { states.append($0) }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 3) { server.accepted && !server.received.isEmpty }
        spinMain(timeout: 0.3) { false }
        expect(server.accepted, "the socket opened")
        expectEqual(states, [])
        expect(!conn.isConnected, "no hello yet")
        expectEqual(conn.peerPid, nil)
        expect(!conn.send(.userTyped(text: "x", tNs: 1)), "nothing goes out before the hello")
        try server.send(.hello(protocol: protocolVersion, coreVersion: "late"))
        spinMain(timeout: 3) { states == [.connected] }
        expectEqual(states, [.connected])
        expect(conn.isConnected, "hello arrived")
        expectEqual(conn.peerPid, getpid())
    }

    test("a core with another protocol is one mismatch state, with no retry") {
        let path = tempSocketPath("v2.sock")
        let server = try TestCoreServer(path: path, hello: .hello(protocol: protocolVersion + 1, coreVersion: "2.0.0"))
        defer { server.stop() }
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        conn.retryInterval = 0.05
        var states: [CoreConnection.State] = []
        conn.onState = { states.append($0) }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 3) { !states.isEmpty }
        spinMain(timeout: 0.6) { false }  // a dozen retry intervals: no flapping
        expectEqual(states, [.mismatch(coreProtocol: protocolVersion + 1)])
        expectEqual(server.accepts, 1)
        expect(!conn.isConnected, "not connected to a mismatched core")
    }

    test("a stop while disconnected arrives after the reconnect, once") {
        let path = tempSocketPath("stop.sock")
        unlink(path)
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        conn.retryInterval = 0.05
        conn.connect()
        defer { conn.close() }
        expect(conn.send(.uiStop(agent: nil, tNs: 10)), "a stop is held, not lost")
        expect(conn.send(.uiStop(agent: nil, tNs: 11)), "a repeat stop is held too")
        expect(!conn.send(.uiAnswer(agent: "A", question: 1, choice: 2)), "an answer is not held")
        let server = try TestCoreServer(path: path)
        defer { server.stop() }
        spinMain(timeout: 3) { server.messages().contains(where: isStop) }
        spinMain(timeout: 0.2) { false }
        let msgs = server.messages()
        expectEqual(msgs.count, 2)
        if msgs.count == 2 {
            expectEqual(msgs[0], .hello(protocol: protocolVersion, appVersion: "1"))
            expectEqual(msgs[1], .uiStop(agent: nil, tNs: 10))  // repeats collapsed into the first
        }
    }

    test("stop outbox holds one stop per agent, each at its first press") {
        var box = StopOutbox()
        box.hold(agent: "A", tNs: 5)
        box.hold(agent: "A", tNs: 6)
        expectEqual(box.take(), [.uiStop(agent: "A", tNs: 5)])
        expectEqual(box.take(), [])
        box.hold(agent: "A", tNs: 7)
        box.hold(agent: "B", tNs: 8)
        box.hold(agent: "A", tNs: 9)
        expectEqual(box.take(), [.uiStop(agent: "A", tNs: 7), .uiStop(agent: "B", tNs: 8)], "C keeps running")
        expectEqual(box.take(), [])
    }

    test("a stop-all or a ninth agent turns the outbox into one stop-all") {
        var box = StopOutbox()
        box.hold(agent: "A", tNs: 1)
        box.hold(agent: nil, tNs: 2)
        box.hold(agent: "B", tNs: 3)
        expectEqual(box.take(), [.uiStop(agent: nil, tNs: 1)], "stop-all covers A and B; the first press's time")
        expectEqual(StopOutbox.maxAgents, 8)
        let eight = (1...8).map { "agent\($0)" }
        for (i, a) in eight.enumerated() { box.hold(agent: a, tNs: UInt64(10 + i)) }
        expectEqual(box.take(), eight.enumerated().map { .uiStop(agent: $1, tNs: UInt64(10 + $0)) }, "eight fit")
        for (i, a) in (eight + ["agent9"]).enumerated() { box.hold(agent: a, tNs: UInt64(20 + i)) }
        expectEqual(box.take(), [.uiStop(agent: nil, tNs: 20)], "the ninth overflows into stop-all")
    }

    test("per-agent stops held while disconnected go out one per agent after the reconnect") {
        let path = tempSocketPath("stops.sock")
        unlink(path)
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        conn.retryInterval = 0.05
        conn.connect()
        defer { conn.close() }
        expect(conn.send(.uiStop(agent: "A", tNs: 10)), "held")
        expect(conn.send(.uiStop(agent: "B", tNs: 11)), "held")
        let server = try TestCoreServer(path: path)
        defer { server.stop() }
        spinMain(timeout: 3) { server.messages().filter(isStop).count >= 2 }
        spinMain(timeout: 0.2) { false }
        expectEqual(server.messages(), [.hello(protocol: protocolVersion, appVersion: "1"),
                                        .uiStop(agent: "A", tNs: 10), .uiStop(agent: "B", tNs: 11)])
    }

    test("core connection retries until the core is up, and after it drops") {
        let path = tempSocketPath("b.sock")
        unlink(path)
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        var states: [CoreConnection.State] = []
        conn.onState = { states.append($0) }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 0.7) { false }  // nothing is listening yet
        expectEqual(states, [])
        expect(!conn.isConnected, "not connected without a server")
        var server = try TestCoreServer(path: path)
        spinMain(timeout: 3) { states == [.connected] }
        expectEqual(states, [.connected])
        server.stop()
        spinMain(timeout: 3) { states == [.connected, .disconnected] }
        expectEqual(states, [.connected, .disconnected])
        expectEqual(conn.peerPid, nil)
        server = try TestCoreServer(path: path)
        defer { server.stop() }
        spinMain(timeout: 3) { states == [.connected, .disconnected, .connected] }
        expectEqual(states, [.connected, .disconnected, .connected])
        expectEqual(conn.peerPid, getpid())
    }

    test("a bad frame from the core drops the connection and reconnects") {
        let path = tempSocketPath("bad.sock")
        let server = try TestCoreServer(path: path)
        defer { server.stop() }
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        conn.retryInterval = 0.05
        var states: [CoreConnection.State] = []
        conn.onState = { states.append($0) }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 3) { states == [.connected] }
        try server.sendRaw(Data([0x00, 0x00, 0x00, 0x01, 0x09]))  // kind 9: out of sync
        spinMain(timeout: 3) { states.count >= 3 }
        expectEqual(states, [.connected, .disconnected, .connected])
        expectEqual(server.accepts, 2)
    }

    test("an unknown core message type is skipped without dropping the connection") {
        let path = tempSocketPath("unknown.sock")
        let server = try TestCoreServer(path: path)
        defer { server.stop() }
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        var states: [CoreConnection.State] = []
        var messages: [CoreMsg] = []
        conn.onState = { states.append($0) }
        conn.onMessage = { messages.append($0) }
        conn.connect()
        defer { conn.close() }
        spinMain(timeout: 3) { states == [.connected] }
        try server.sendRaw(encodeFrame(.json(Data(#"{"type":"from.the.future","x":1}"#.utf8))))
        try server.send(.speak(text: "still here"))
        spinMain(timeout: 3) { messages.contains(.speak(text: "still here")) }
        expect(messages.contains(.speak(text: "still here")), "the next message arrives: \(messages)")
        expectEqual(states, [.connected])
        expectEqual(server.accepts, 1)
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

        // connect() reports it through onState, and doesn't loop.
        let conn = CoreConnection(socketPath: long, appVersion: "1")
        var states: [CoreConnection.State] = []
        conn.onState = { states.append($0) }
        conn.connect()
        spinMain(timeout: 1) { !states.isEmpty }
        expectEqual(states, [.failed(.pathTooLong(long.utf8.count))])
        expectEqual(conn.loops, 0)
    }

    test("close then connect leaves exactly one connection loop") {
        let path = tempSocketPath("race.sock")
        let server = try TestCoreServer(path: path)
        defer { server.stop() }
        let conn = CoreConnection(socketPath: path, appVersion: "1")
        conn.retryInterval = 0.05
        var states: [CoreConnection.State] = []
        conn.onState = { states.append($0) }
        conn.connect()
        spinMain(timeout: 3) { states == [.connected] }
        for _ in 0..<5 {
            conn.close()
            conn.connect()
        }
        spinMain(timeout: 0.5) { false }
        expectEqual(conn.loops, 1)
        conn.close()
        spinMain(timeout: 2) { conn.loops == 0 }
        expectEqual(conn.loops, 0)
    }

    test("write buffer caps at its limit and drops audio first") {
        var buf = WriteBuffer(cap: 100)
        let audio = Data(count: 40)
        expect(buf.push(audio, audio: true), "1st audio fits")
        expect(buf.push(audio, audio: true), "2nd audio fits")
        expect(!buf.push(audio, audio: true), "3rd audio is over the cap: dropped")
        expectEqual(buf.bytes, 80)
        let control = Data(repeating: 7, count: 50)
        expect(buf.push(control, audio: false), "a control frame makes room by dropping audio")
        expectEqual(buf.bytes, 90)
        expectEqual(buf.pop(), audio)
        expectEqual(buf.pop(), control)
        expectEqual(buf.pop(), nil)
        expectEqual(buf.bytes, 0)
        expectEqual(CoreConnection.writeCap, 1 << 20)
    }

    test("core is launched as wingsuit-core run --socket <path>") {
        expectEqual(CoreLauncher.arguments(socketPath: "/s/core.sock"), ["run", "--socket", "/s/core.sock"])
        // Freed screenshots and models go back to macOS; the user's own environment stays.
        expectEqual(CoreLauncher.environment(["PATH": "/bin"]), ["PATH": "/bin", "MallocSpaceEfficient": "1"])
        expectEqual(CoreLauncher.environment(["MallocSpaceEfficient": "0"]), ["MallocSpaceEfficient": "0"])
        let exe = URL(fileURLWithPath: "/Applications/Wingsuit.app/Contents/MacOS/Wingsuit")
        expectEqual(CoreLauncher.coreURL(nextTo: exe).path, "/Applications/Wingsuit.app/Contents/MacOS/wingsuit-core")
    }

    test("a core the app launched is relaunched with backoff 1 2 4 … 30 s") {
        var backoff = Backoff()
        expectEqual((0..<8).map { _ in backoff.next() }, [1, 2, 4, 8, 16, 30, 30, 30])
        backoff.reset()
        expectEqual(backoff.next(), 1)
    }

    test("a relaunch races a dying core, and a later retry connects") {
        let link = FakeLink()
        let clock = FakeClock()
        var cores: [FakeCore] = []
        let launcher = CoreLauncher(spawn: { path, onExit in
            expectEqual(path, link.socketPath)
            let core = FakeCore(onExit: onExit)
            cores.append(core)
            return .started(core)
        }, schedule: clock.schedule, now: { clock.now })

        // The old copy's core still answers when the new copy looks: nothing is launched.
        link.isConnected = true
        launcher.launchIfNoCore(link)
        clock.runNext()
        expectEqual(cores.count, 0)

        // It exits and the socket drops: retry, whoever launched it.
        link.isConnected = false
        launcher.linkChanged(.disconnected)
        clock.runNext()
        expectEqual(cores.count, 1)
        // That core fails (status 1, not the already-running 3): retry later.
        cores[0].exit(status: 1)
        clock.runNext()
        expectEqual(cores.count, 2)
        // No core answers yet, but this one is still starting: it is left alone.
        clock.runNext()
        expectEqual(cores.count, 2)
        link.isConnected = true
        launcher.linkChanged(.connected)
        expectEqual(clock.pending, 0, "connected: no retry left")
        // 1 s after launch, then the backoff: the exit found a retry waiting and took no step of it.
        expectEqual(clock.delays, [1, 1, 2, 4, 8])

        // A drop after a connection that held starts the backoff over.
        clock.pass(60)
        link.isConnected = false
        launcher.linkChanged(.disconnected)
        expectEqual(clock.delays.last, 1)
        // Quitting stops the core and every retry.
        launcher.terminate()
        expectEqual(clock.pending, 0)
        expect(cores[1].terminated, "the app's core is stopped")
        launcher.linkChanged(.disconnected)
        cores[1].exit(status: 0)
        expectEqual(clock.pending, 0)
    }

    test("the launcher stops for good when its core exits 3, until a connect and a drop") {
        let link = FakeLink()
        let clock = FakeClock()
        var cores: [FakeCore] = []
        let launcher = CoreLauncher(spawn: { _, onExit in
            let core = FakeCore(onExit: onExit)
            cores.append(core)
            return .started(core)
        }, schedule: clock.schedule, now: { clock.now })
        launcher.launchIfNoCore(link)
        clock.runNext()
        expectEqual(cores.count, 1)
        // A core we can't talk to holds the socket: ours exits 3 and nothing is scheduled.
        cores[0].exit(status: 3)
        expectEqual(clock.pending, 0, "no retry after status 3")
        expectEqual(cores.count, 1)
        // That core goes away after a connect: the normal path runs again.
        link.isConnected = true
        launcher.linkChanged(.connected)
        link.isConnected = false
        launcher.linkChanged(.disconnected)
        clock.runNext()
        expectEqual(cores.count, 2, "launched again after a connect and a drop")
    }

    test("the launcher with no bundled core looks once and schedules nothing") {
        let link = FakeLink()
        let clock = FakeClock()
        var looks = 0
        let launcher = CoreLauncher(spawn: { _, _ in
            looks += 1
            return .noCore
        }, schedule: clock.schedule, now: { clock.now })
        launcher.launchIfNoCore(link)
        clock.runNext()
        expectEqual(looks, 1)
        expectEqual(clock.pending, 0, "nothing to launch: no 30 s retries")
        launcher.linkChanged(.connected)
        launcher.linkChanged(.disconnected)
        expectEqual(clock.pending, 0)
        expectEqual(looks, 1)
    }

    test("a core of another version stops the launch retries") {
        let link = FakeLink()
        let clock = FakeClock()
        var spawned = 0
        let launcher = CoreLauncher(spawn: { _, onExit in
            spawned += 1
            return .started(FakeCore(onExit: onExit))
        }, schedule: clock.schedule, now: { clock.now })
        launcher.launchIfNoCore(link)
        launcher.linkChanged(.mismatch(coreProtocol: 2))
        expectEqual(clock.pending, 0)
        expectEqual(spawned, 0)
    }

    test("a core that says hello and dies at once is not relaunched every second or two") {
        let link = FakeLink()
        let clock = FakeClock()
        var cores: [FakeCore] = []
        let launcher = CoreLauncher(spawn: { _, onExit in
            let core = FakeCore(onExit: onExit)
            cores.append(core)
            return .started(core)
        }, schedule: clock.schedule, now: { clock.now })
        launcher.launchIfNoCore(link)
        for _ in 0..<5 {
            clock.runNext()
            link.isConnected = true
            launcher.linkChanged(.connected)
            clock.pass(0.5)
            link.isConnected = false
            launcher.linkChanged(.disconnected)
            cores.last?.exit(status: 1)
        }
        expectEqual(cores.count, 5)
        // The wait keeps growing to the 30 s cap.
        expectEqual(clock.delays.last, Backoff.maxSeconds)
        expect(clock.delays.suffix(3).allSatisfy { $0 >= 8 }, "\(clock.delays)")
    }

    test("only a connection that held for a few seconds starts the backoff over") {
        var plan = LaunchPlan()
        _ = plan.start(after: 1)
        _ = plan.decide(.retryFired, connected: false, coreRunning: false)
        _ = plan.spawned(.started)  // the look-again takes the first step, 1 s
        _ = plan.linkChanged(.connected, at: 100)
        expectEqual(plan.linkChanged(.disconnected, at: 100 + Backoff.stableSeconds - 0.1), [.schedule(2)])
        _ = plan.linkChanged(.connected, at: 200)
        expectEqual(plan.linkChanged(.disconnected, at: 200 + Backoff.stableSeconds), [.schedule(1)])
        // A drop with no connect since the last one has nothing to judge by: no reset.
        _ = plan.decide(.retryFired, connected: false, coreRunning: false)
        expectEqual(plan.linkChanged(.disconnected, at: 900), [.schedule(2)])
    }

    // MARK: The launch decision (pure)

    test("a core that exits 3 is never launched again, and no retry waits") {
        var plan = LaunchPlan()
        expectEqual(plan.start(after: 1), [.schedule(1)])
        expectEqual(plan.decide(.retryFired, connected: false, coreRunning: false), [.spawn])
        expectEqual(plan.spawned(.started), [.schedule(1)])
        // It finds another core on the socket (one we can't talk to) and exits 3 before the retry fires.
        expectEqual(plan.decide(.exited(status: LaunchPlan.alreadyRunningStatus), connected: false, coreRunning: false),
                    [.cancelRetry])
        expect(!plan.retryPending, "no retry waits")
        // Nothing starts it again: a stale retry, another exit, a drop.
        expectEqual(plan.decide(.retryFired, connected: false, coreRunning: false), [])
        expectEqual(plan.decide(.exited(status: 1), connected: false, coreRunning: false), [])
        expectEqual(plan.linkChanged(.disconnected, at: 60), [])
        expectEqual(plan.linkChanged(.mismatch(coreProtocol: 2), at: 60), [])
        expect(!plan.retryPending, "still nothing waits")
    }

    test("a death or a retry while connected does nothing") {
        var plan = LaunchPlan()
        _ = plan.start(after: 1)
        _ = plan.decide(.retryFired, connected: false, coreRunning: false)
        _ = plan.spawned(.started)
        expect(plan.retryPending, "a look-again waits after the launch")
        // A core started from a terminal answered first; the retry fires before the link says so.
        expectEqual(plan.decide(.retryFired, connected: true, coreRunning: true), [])
        expect(!plan.retryPending, "nothing scheduled")
        // Our core exits while connected, whatever the status: nothing.
        expectEqual(plan.decide(.exited(status: 1), connected: true, coreRunning: false), [])
        expectEqual(plan.decide(.exited(status: LaunchPlan.alreadyRunningStatus), connected: true, coreRunning: false), [])
        expect(!plan.retryPending, "still nothing scheduled")
        // It didn't stop the launcher either: when the terminal core goes, the normal path runs.
        expectEqual(plan.linkChanged(.connected, at: 0), [])
        expectEqual(plan.linkChanged(.disconnected, at: 60), [.schedule(1)])
    }

    test("a connect cancels the pending retry") {
        var plan = LaunchPlan()
        _ = plan.start(after: 1)
        expect(plan.retryPending, "the first look waits")
        expectEqual(plan.linkChanged(.connected, at: 0), [.cancelRetry])
        expect(!plan.retryPending, "cancelled")
    }

    test("a disconnect after a status-3 stop allows launching again") {
        var plan = LaunchPlan()
        _ = plan.start(after: 1)
        _ = plan.decide(.retryFired, connected: false, coreRunning: false)
        _ = plan.spawned(.started)
        _ = plan.decide(.exited(status: LaunchPlan.alreadyRunningStatus), connected: false, coreRunning: false)
        // The other core shows up and later goes away: launching is allowed again, from the start.
        expectEqual(plan.linkChanged(.connected, at: 0), [])
        expectEqual(plan.linkChanged(.disconnected, at: 60), [.schedule(1)])
        expectEqual(plan.decide(.retryFired, connected: false, coreRunning: false), [.spawn])
    }

    test("with no bundled core the launcher says so once and schedules nothing") {
        var plan = LaunchPlan()
        var effects = plan.start(after: 1)
        effects += plan.decide(.retryFired, connected: false, coreRunning: false)
        effects += plan.spawned(.noCore)
        expect(!plan.retryPending, "nothing to launch: no retry")
        // A core started from a terminal comes and goes, twice.
        for _ in 0..<2 {
            effects += plan.linkChanged(.connected, at: 0)
            effects += plan.linkChanged(.disconnected, at: 60)
            effects += plan.decide(.retryFired, connected: false, coreRunning: false)
        }
        expectEqual(effects.filter { $0 == .reportNoCore }.count, 1, "logged once")
        expectEqual(effects.filter { $0 == .spawn }.count, 1, "looked for the core once")
        expect(!plan.retryPending, "nothing scheduled")
    }

    test("the launcher's already-running status is the core's") {
        let server = try String(contentsOf: repoRoot.appendingPathComponent("crates/core/src/server.rs"), encoding: .utf8)
        expect(server.contains("pub const ALREADY_RUNNING_EXIT: u8 = \(LaunchPlan.alreadyRunningStatus);"),
               "Rust ALREADY_RUNNING_EXIT is \(LaunchPlan.alreadyRunningStatus)")
        expectEqual(LaunchPlan.alreadyRunningStatus, 3)
    }

    test("a core killed by a signal never reads as an exit status") {
        expectEqual(LaunchPlan.exitStatus(reason: .exit, status: 3), 3)
        expectEqual(LaunchPlan.exitStatus(reason: .uncaughtSignal, status: 3), 131, "SIGQUIT is not AlreadyRunning")
        expectEqual(LaunchPlan.exitStatus(reason: .uncaughtSignal, status: 15), 143)
    }

    test("the socket directory is created 0700, and a failure is reported") {
        let dir = socketDir.appendingPathComponent("home/nested")
        try CoreLauncher.prepareSocketDirectory(for: dir.appendingPathComponent("core.sock").path)
        let attrs = try FileManager.default.attributesOfItem(atPath: dir.path)
        expectEqual((attrs[.posixPermissions] as? NSNumber)?.intValue, 0o700)
        // A file where the directory should be: the error comes back.
        let blocked = socketDir.appendingPathComponent("file")
        FileManager.default.createFile(atPath: blocked.path, contents: Data())
        do {
            try CoreLauncher.prepareSocketDirectory(for: blocked.appendingPathComponent("core.sock").path)
            expect(false, "a file in the way was ignored")
        } catch {}
    }

    test("a send the user made while disconnected says so on the bar") {
        let notice = BarState(kind: .waiting, text: "Wingsuit isn't working right now, so that didn't go through")
        expectEqual(ConnectionNotice.bar(after: .uiAnswer(agent: "A", question: 1, choice: 2), delivered: false, userInitiated: true), notice)
        expectEqual(ConnectionNotice.bar(after: .uiConsent(cloud: false), delivered: false, userInitiated: true), notice)
        expectEqual(ConnectionNotice.bar(after: .userTask(text: "hi", tNs: 1), delivered: false, userInitiated: true), notice)
        expectEqual(ConnectionNotice.bar(after: .userDismiss(tNs: 1), delivered: false, userInitiated: true), nil)
        expectEqual(ConnectionNotice.bar(after: .userTyped(text: "hi", tNs: 1), delivered: false, userInitiated: true), notice)
        expectEqual(ConnectionNotice.bar(after: .uiAnswer(agent: "A", question: 1, choice: 2), delivered: true, userInitiated: true), nil)
        // Background traffic is dropped quietly.
        expectEqual(ConnectionNotice.bar(after: .transcriptPartial(utterance: 1, text: "x", tNs: 1), delivered: false, userInitiated: true), nil)
        expectEqual(ConnectionNotice.bar(after: .doctorRequest, delivered: false, userInitiated: true), nil)
        // A warm-up hint is background traffic too: opening the panel while the core is away says nothing.
        expectEqual(ConnectionNotice.bar(after: .uiIntent(kind: .panelOpen, tNs: 1), delivered: false, userInitiated: true), nil)
        // So is the end-of-audio marker: the mic closing while the core is away says nothing.
        expectEqual(ConnectionNotice.bar(after: .micClosed(tNs: 1), delivered: false, userInitiated: true), nil)
        // The settings page's model question is background traffic: its own status line says checking failed.
        expectEqual(ConnectionNotice.bar(after: .modelsRequest(id: 1), delivered: false, userInitiated: true), nil)
        // What the user didn't make says nothing, even a hotkey message (a hands-free timeout's toggle).
        expectEqual(ConnectionNotice.bar(after: .hotkey(action: .toggle, tNs: 1), delivered: false, userInitiated: true),
                    notice)
        expectEqual(ConnectionNotice.bar(after: .hotkey(action: .toggle, tNs: 1), delivered: false, userInitiated: false),
                    nil)
        expectEqual(ConnectionNotice.bar(for: .mismatch(coreProtocol: 2)),
                    BarState(kind: .waiting, text: "Wingsuit needs a reinstall: its parts don't match."))
        expectEqual(ConnectionNotice.bar(for: .failed(.pathTooLong(200))),
                    BarState(kind: .waiting, text: "Wingsuit can't start: your home folder's path is too long."))
        expectEqual(ConnectionNotice.bar(for: .connected), nil)
    }

    test("default socket path is under Application Support, or WINGSUIT_HOME") {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        expectEqual(Paths.socketPath(environment: [:]), home + "/Library/Application Support/Wingsuit/core.sock")
        expectEqual(Paths.socketPath(environment: ["WINGSUIT_HOME": "/tmp/wh"]), "/tmp/wh/core.sock")
    }

    test("connection tests leave no temp dirs behind") {
        try? FileManager.default.removeItem(at: socketDir)
        expect(!FileManager.default.fileExists(atPath: socketDir.path), "\(socketDir.path) removed")
    }
    try? FileManager.default.removeItem(at: socketDir)  // also when a filter skipped the test above
}

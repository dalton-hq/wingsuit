import Foundation

// The shell's side of the socket to the Rust core: a POSIX AF_UNIX stream socket (simpler than
// NWConnection for a blocking audio writer, and NWEndpoint.unix traps on long paths).
// Reads run on their own thread; writes go through one serial queue; callbacks land on the main queue.

/// Where the core's files live. Mirrors the core's `paths` module (`$WINGSUIT_HOME` wins).
enum Paths {
    static func home(environment: [String: String] = ProcessInfo.processInfo.environment) -> String {
        if let home = environment["WINGSUIT_HOME"], !home.isEmpty { return home }
        return FileManager.default.homeDirectoryForCurrentUser.path + "/Library/Application Support/Wingsuit"
    }

    static func socketPath(environment: [String: String] = ProcessInfo.processInfo.environment) -> String {
        (home(environment: environment) as NSString).appendingPathComponent("core.sock")
    }
}

enum CoreConnectionError: Error, Equatable {
    /// `sun_path` holds 104 bytes including the terminating NUL; longer paths are silently truncated.
    case pathTooLong(Int)
}

/// The one-slot outbox for `ui.stop` while the core is unreachable. A stop is never lost: it goes out
/// right after the next good hello. Repeat stops collapse into one (the first press's time). Stops for
/// different agents collapse into stop-all, because stopping more is safe and stopping less is not.
struct StopOutbox {
    private var held: (agent: String?, tNs: UInt64)?

    mutating func hold(agent: String?, tNs: UInt64) {
        guard let h = held else {
            held = (agent, tNs)
            return
        }
        held = (h.agent == agent ? h.agent : nil, h.tNs)
    }

    mutating func take() -> ShellMsg? {
        defer { held = nil }
        return held.map { .uiStop(agent: $0.agent, tNs: $0.tNs) }
    }
}

/// Frames waiting for the socket, capped in bytes. Over the cap an audio frame is dropped; a control
/// frame makes room by dropping queued audio, oldest first (control frames are small and few).
struct WriteBuffer {
    let cap: Int
    private var frames: [(data: Data, audio: Bool)] = []
    private(set) var bytes = 0

    init(cap: Int) {
        self.cap = cap
    }

    /// false: the frame was dropped.
    mutating func push(_ data: Data, audio: Bool) -> Bool {
        if audio {
            guard bytes + data.count <= cap else { return false }
        } else {
            while bytes + data.count > cap, let i = frames.firstIndex(where: \.audio) {
                bytes -= frames[i].data.count
                frames.remove(at: i)
            }
        }
        frames.append((data, audio))
        bytes += data.count
        return true
    }

    mutating func pop() -> Data? {
        guard !frames.isEmpty else { return nil }
        let first = frames.removeFirst()
        bytes -= first.data.count
        return first.data
    }

    mutating func removeAll() {
        frames.removeAll()
        bytes = 0
    }
}

final class CoreConnection {
    enum State: Equatable {
        /// The core's hello arrived with our protocol version.
        case connected
        /// A connection that was up dropped. Retrying.
        case disconnected
        /// The core speaks another protocol version. No retry: reinstalling fixes it, retrying never does.
        case mismatch(coreProtocol: UInt32)
        /// connect() can't run at all (a socket path too long for `sun_path`).
        case failed(CoreConnectionError)
    }

    /// The write queue's cap. Audio is 32 KB/s, so this is about 30 s of audio when the core stops reading.
    static let writeCap = 1 << 20

    let socketPath: String
    let appVersion: String
    /// Every decoded core message (including the core's hello), on `callbackQueue` (main by default).
    var onMessage: (CoreMsg) -> Void = { _ in }
    /// Connection state changes, on `callbackQueue`.
    var onState: (State) -> Void = { _ in }
    var callbackQueue: DispatchQueue = .main
    /// How long to wait between connection attempts.
    var retryInterval: TimeInterval = 0.5

    private let log = Log("core")
    private let lock = NSLock()
    // Everything below is guarded by `lock`.
    private var fd: Int32 = -1
    /// The core's hello arrived on `fd`: control messages may go out.
    private var ready = false
    private var running = false
    private var loopCount = 0
    private var outbox = StopOutbox()
    private var buffer = WriteBuffer(cap: CoreConnection.writeCap)

    private let wake = DispatchSemaphore(value: 0)
    private let writeQueue = DispatchQueue(label: "dev.wingsuit.core.write")

    init(socketPath: String = Paths.socketPath(), appVersion: String = CoreConnection.bundleVersion) {
        self.socketPath = socketPath
        self.appVersion = appVersion
    }

    static var bundleVersion: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1.0"
    }

    static func validate(socketPath path: String) throws {
        let max = MemoryLayout.size(ofValue: sockaddr_un().sun_path) - 1
        if path.utf8.count > max { throw CoreConnectionError.pathTooLong(path.utf8.count) }
    }

    /// The core's hello arrived and the connection is still up.
    var isConnected: Bool {
        lock.lock(); defer { lock.unlock() }
        return ready
    }

    /// How many connection loops are alive (0 or 1).
    var loops: Int {
        lock.lock(); defer { lock.unlock() }
        return loopCount
    }

    /// Starts connecting in the background, retrying every `retryInterval` until the core answers,
    /// and again whenever the connection drops. Calling it twice does nothing; after `close()` it
    /// reuses a loop that hasn't exited yet, so there is only ever one.
    func connect() {
        do {
            try CoreConnection.validate(socketPath: socketPath)
        } catch let error as CoreConnectionError {
            log.error("socket path too long (\(socketPath.utf8.count) bytes): \(socketPath)")
            deliverState(.failed(error))
            return
        } catch {
            return
        }
        lock.lock()
        running = true
        guard loopCount == 0 else { lock.unlock(); return }
        loopCount = 1
        lock.unlock()
        let thread = Thread { [weak self] in self?.run() }
        thread.name = "dev.wingsuit.core.read"
        thread.start()
    }

    /// Stops retrying and closes the socket.
    func close() {
        lock.lock()
        running = false
        if fd >= 0 { shutdown(fd, SHUT_RDWR) }  // under the lock: fd can't be closed and reused meanwhile
        lock.unlock()
        wake.signal()
    }

    /// Sends a control message. true when it is on its way: written, or a `ui.stop` held for the next
    /// connection. false when it was dropped because the core isn't connected (or it can't be encoded).
    @discardableResult
    func send(_ msg: ShellMsg) -> Bool {
        let frame: Data
        do {
            frame = try tryEncodeFrame(.json(try ProtoCoding.encode(msg)))
        } catch {
            log.error("dropping \(msg.typeName): \(error)")
            return false
        }
        lock.lock()
        if !ready {
            if case let .uiStop(agent, tNs) = msg {
                outbox.hold(agent: agent, tNs: tNs)
                lock.unlock()
                log.notice("core not connected: holding ui.stop for the next connection")
                return true
            }
            lock.unlock()
            return false
        }
        let queued = buffer.push(frame, audio: false)
        lock.unlock()
        if queued { drain() }
        return queued
    }

    /// Sends audio. Dropped (false) while disconnected or when the write queue is full, like a dropped
    /// mic frame.
    @discardableResult
    func sendAudio(tNs: UInt64, samples: [Int16]) -> Bool {
        guard let frame = try? tryEncodeFrame(.audio(tNs: tNs, samples: samples)) else { return false }
        lock.lock()
        let queued = ready && buffer.push(frame, audio: true)
        lock.unlock()
        if queued { drain() }
        return queued
    }

    // MARK: - Internals

    private func run() {
        while true {
            lock.lock()
            guard running else {
                loopCount = 0
                lock.unlock()
                return
            }
            lock.unlock()
            let sock = CoreConnection.openSocket(path: socketPath)
            guard sock >= 0 else {
                _ = wake.wait(timeout: .now() + retryInterval)
                continue
            }
            lock.lock()
            let stillRunning = running
            if stillRunning { fd = sock }
            lock.unlock()
            if !stillRunning {
                Darwin.close(sock)
                continue
            }
            log.info("socket open at \(socketPath)")
            // Our hello goes first; nothing else goes out until the core's hello arrives.
            if let hello = try? tryEncodeFrame(.json(ProtoCoding.encode(ShellMsg.hello(protocol: protocolVersion,
                                                                                         appVersion: appVersion)))) {
                writeQueue.async { CoreConnection.writeAll(sock, hello) }
            }
            let outcome = readLoop(sock)
            lock.lock()
            let wasReady = ready
            ready = false
            fd = -1
            buffer.removeAll()
            if case .mismatch = outcome { running = false }
            lock.unlock()
            // Close on the write queue, so no pending write lands on a reused descriptor number.
            writeQueue.sync { _ = Darwin.close(sock) }
            switch outcome {
            case let .mismatch(core):
                log.error("core speaks protocol \(core), this app \(protocolVersion): not retrying")
                deliverState(.mismatch(coreProtocol: core))
            case .dropped:
                log.info("disconnected from \(socketPath)")
                if wasReady { deliverState(.disconnected) }
                if isRunning { _ = wake.wait(timeout: .now() + retryInterval) }
            }
        }
    }

    private var isRunning: Bool {
        lock.lock(); defer { lock.unlock() }
        return running
    }

    private enum ReadOutcome {
        case dropped
        case mismatch(UInt32)
    }

    /// Reads until the connection ends. The first frame must be the core's hello with our protocol.
    private func readLoop(_ sock: Int32) -> ReadOutcome {
        var decoder = FrameDecoder()
        var buf = [UInt8](repeating: 0, count: 64 * 1024)
        var greeted = false
        while true {
            let n = buf.withUnsafeMutableBytes { read(sock, $0.baseAddress, $0.count) }
            if n < 0 && errno == EINTR { continue }
            if n <= 0 { return .dropped }
            decoder.push(Data(buf[0..<n]))
            do {
                while let frame = try decoder.next() {
                    guard case let .json(data) = frame else { continue }  // the core sends no audio
                    let msg: CoreMsg
                    do {
                        msg = try ProtoCoding.decode(CoreMsg.self, from: data)
                    } catch {
                        log.error("skipping a core message this app doesn't know: \(error)")
                        continue
                    }
                    if !greeted {
                        guard case let .hello(proto, coreVersion) = msg else {
                            log.error("the core's first message was \(msg.typeName), not hello")
                            return .dropped
                        }
                        guard proto == protocolVersion else { return .mismatch(proto) }
                        greeted = true
                        log.info("connected to core \(coreVersion)")
                        becomeReady(sock)
                    }
                    callbackQueue.async { [weak self] in self?.onMessage(msg) }
                }
            } catch {
                log.error("frame stream out of sync: \(error)")
                return .dropped
            }
        }
    }

    /// The core's hello arrived: control messages may go out, a held stop first.
    private func becomeReady(_ sock: Int32) {
        lock.lock()
        guard fd == sock else { lock.unlock(); return }
        ready = true
        var flushed = false
        if let stop = outbox.take(), let frame = try? tryEncodeFrame(.json(ProtoCoding.encode(stop))) {
            flushed = buffer.push(frame, audio: false)
        }
        lock.unlock()
        deliverState(.connected)
        if flushed { drain() }
    }

    private func deliverState(_ state: State) {
        callbackQueue.async { [weak self] in self?.onState(state) }
    }

    /// Writes everything queued, in order, on the write queue.
    private func drain() {
        writeQueue.async { [weak self] in
            guard let self else { return }
            while true {
                self.lock.lock()
                let sock = self.fd
                let next = sock >= 0 ? self.buffer.pop() : nil
                self.lock.unlock()
                guard let frame = next else { return }
                if !CoreConnection.writeAll(sock, frame) { return }  // the reader sees the drop
            }
        }
    }

    @discardableResult
    private static func writeAll(_ sock: Int32, _ frame: Data) -> Bool {
        frame.withUnsafeBytes { raw in
            var offset = 0
            while offset < raw.count {
                let n = Darwin.write(sock, raw.baseAddress! + offset, raw.count - offset)
                if n < 0 && errno == EINTR { continue }
                if n <= 0 { return false }
                offset += n
            }
            return true
        }
    }

    /// Connects a stream socket to `path`. Returns -1 when nothing is listening.
    private static func openSocket(path: String) -> Int32 {
        let sock = socket(AF_UNIX, SOCK_STREAM, 0)
        guard sock >= 0 else { return -1 }
        var on: Int32 = 1
        setsockopt(sock, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
        var addr = sockaddr_un()
        addr.sun_family = sa_family_t(AF_UNIX)
        let bytes = Array(path.utf8)
        withUnsafeMutableBytes(of: &addr.sun_path) { raw in
            for (i, b) in bytes.enumerated() where i < raw.count - 1 { raw[i] = b }
        }
        let size = socklen_t(MemoryLayout<sockaddr_un>.size)
        let ok = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.connect(sock, $0, size) }
        }
        if ok != 0 {
            Darwin.close(sock)
            return -1
        }
        return sock
    }
}

/// What the bar says about the connection. One line each.
enum ConnectionNotice {
    static let notConnected = "Not connected to the core"
    static let mismatch = "Wingsuit core is a different version. Reinstall."
    static let pathTooLong = "Wingsuit can't open its core socket: the path is too long."

    /// After a send: the notice for a message the user made that was dropped. Background traffic
    /// (transcripts, activity, OCR, doctor requests) is dropped quietly.
    static func bar(after msg: ShellMsg, delivered: Bool) -> BarState? {
        guard !delivered else { return nil }
        switch msg {
        case .uiAnswer, .uiConsent, .userTyped, .uiResume, .uiStuck, .settingsSet, .hotkey, .uiStop:
            return BarState(kind: .waiting, text: notConnected)
        case .hello, .transcriptPartial, .transcriptFinal, .userActivity, .ocrResult, .doctorRequest:
            return nil
        }
    }

    /// The bar for a connection state that needs the user. nil: nothing to say.
    static func bar(for state: CoreConnection.State) -> BarState? {
        switch state {
        case .connected, .disconnected: return nil
        case .mismatch: return BarState(kind: .waiting, text: mismatch)
        case .failed: return BarState(kind: .waiting, text: pathTooLong)
        }
    }

    /// True for a bar this enum put up, so a reconnect can take it down.
    static func isNotice(_ bar: BarState) -> Bool {
        bar.kind == .waiting && bar.detail == nil && [notConnected, mismatch, pathTooLong].contains(bar.text)
    }
}

/// Retry delays for launching the core: 1, 2, 4 … 30 s. Reset once a core is connected.
struct Backoff {
    static let maxSeconds: TimeInterval = 30
    private var attempt = 0

    mutating func next() -> TimeInterval {
        defer { attempt += 1 }
        return min(Self.maxSeconds, pow(2, Double(min(attempt, 16))))
    }

    mutating func reset() {
        attempt = 0
    }
}

/// The connection as the launcher sees it.
protocol CoreLink: AnyObject {
    var isConnected: Bool { get }
    var socketPath: String { get }
}

extension CoreConnection: CoreLink {}

/// A core process the launcher started.
protocol CoreProcess: AnyObject {
    var isRunning: Bool { get }
    func terminate()
}

extension Process: CoreProcess {}

/// Starts the bundled core (`Contents/MacOS/wingsuit-core run --socket <path>`) whenever no core
/// answers, and keeps trying with backoff until one does: after launch, when the connection drops
/// (whoever started that core), and when a core it started exits. A core that exits because another
/// still holds the lock (`AlreadyRunning`, for example the old copy's core during a relaunch) is
/// retried later like any other. A core of another version stops the retries: reinstalling fixes it.
/// The core is a child process, so it runs on Wingsuit.app's permission grants.
final class CoreLauncher {
    /// Starts a core on `socketPath`; `onExit` gets its status (on the main queue). nil: it could not.
    typealias Spawn = (_ socketPath: String, _ onExit: @escaping (Int32) -> Void) -> CoreProcess?
    /// Runs `work` after `delay` seconds; the returned closure cancels it.
    typealias Schedule = (_ delay: TimeInterval, _ work: @escaping () -> Void) -> () -> Void

    private let log = Log("core")
    private let spawn: Spawn
    private let schedule: Schedule
    private weak var link: CoreLink?
    private var process: CoreProcess?
    /// Which launch `process` is, so a stale exit is ignored.
    private var generation = 0
    private var backoff = Backoff()
    private var stopping = false
    /// A core of another version answers, or the socket can't work: launching more won't help.
    private var halted = false
    private var cancelPending: (() -> Void)?

    init(spawn: @escaping Spawn = CoreLauncher.spawnBundledCore, schedule: @escaping Schedule = CoreLauncher.onMain) {
        self.spawn = spawn
        self.schedule = schedule
    }

    static func arguments(socketPath: String) -> [String] {
        ["run", "--socket", socketPath]
    }

    /// The core binary sits next to the app's executable in Contents/MacOS.
    static func coreURL(nextTo executable: URL) -> URL {
        executable.deletingLastPathComponent().appendingPathComponent("wingsuit-core")
    }

    /// Creates the socket's directory, private to the user (0700). Throws when it can't.
    static func prepareSocketDirectory(for socketPath: String) throws {
        let dir = (socketPath as NSString).deletingLastPathComponent
        try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
    }

    /// After `delay` seconds, launches the core unless `link` is up by then, and keeps trying.
    func launchIfNoCore(_ link: CoreLink, after delay: TimeInterval = 1.0) {
        self.link = link
        retry(after: delay)
    }

    /// The connection changed: connected stops the retries and starts the backoff over; a drop retries.
    func linkChanged(_ state: CoreConnection.State) {
        switch state {
        case .connected:
            halted = false
            backoff.reset()
            cancelRetry()
        case .disconnected:
            retry(after: backoff.next())
        case .mismatch, .failed:
            halted = true
            cancelRetry()
        }
    }

    /// Stops a core this app launched (not one started from a terminal), and every retry.
    func terminate() {
        stopping = true
        cancelRetry()
        guard let p = process, p.isRunning else { return }
        p.terminate()
    }

    /// Schedules one attempt, unless one is already waiting. The delay is taken (and the backoff
    /// advanced) only when one is scheduled.
    private func retry(after delay: @autoclosure () -> TimeInterval) {
        guard !stopping, !halted, link != nil, cancelPending == nil else { return }
        cancelPending = schedule(delay()) { [weak self] in
            guard let self else { return }
            cancelPending = nil
            attempt()
        }
    }

    private func cancelRetry() {
        cancelPending?()
        cancelPending = nil
    }

    /// No core answers: launch one unless ours is still starting, then look again later.
    private func attempt() {
        guard !stopping, !halted, let link, !link.isConnected else { return }
        if process?.isRunning != true {
            generation += 1
            let launch = generation
            process = spawn(link.socketPath) { [weak self] status in self?.exited(launch, status: status) }
        }
        retry(after: backoff.next())
    }

    private func exited(_ launch: Int, status: Int32) {
        guard launch == generation, !stopping else { return }
        process = nil
        log.error("core exited (status \(status)); trying again")
        retry(after: backoff.next())
    }

    /// `DispatchQueue.main.asyncAfter`, cancellable.
    static func onMain(_ delay: TimeInterval, _ work: @escaping () -> Void) -> () -> Void {
        let item = DispatchWorkItem(block: work)
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: item)
        return { item.cancel() }
    }

    /// The real spawn: the bundled core next to the app's executable.
    static func spawnBundledCore(socketPath: String, onExit: @escaping (Int32) -> Void) -> CoreProcess? {
        let log = Log("core")
        guard (try? CoreConnection.validate(socketPath: socketPath)) != nil else { return nil }
        guard let exe = Bundle.main.executableURL else { return nil }
        let core = CoreLauncher.coreURL(nextTo: exe)
        guard FileManager.default.isExecutableFile(atPath: core.path) else {
            log.notice("no bundled core at \(core.path); start one with `wingsuit run`")
            return nil
        }
        do {
            try CoreLauncher.prepareSocketDirectory(for: socketPath)
        } catch {
            log.error("could not create the socket directory: \(error)")
            return nil
        }
        let p = Process()
        p.executableURL = core
        p.arguments = CoreLauncher.arguments(socketPath: socketPath)
        p.terminationHandler = { dead in
            let status = dead.terminationStatus
            DispatchQueue.main.async { onExit(status) }
        }
        do {
            try p.run()
            log.info("launched core pid \(p.processIdentifier)")
            return p
        } catch {
            log.error("could not launch core: \(error)")
            return nil
        }
    }
}

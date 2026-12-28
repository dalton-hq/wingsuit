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

/// The outbox for `ui.stop` while the core is unreachable. A stop is never lost: it goes out right after
/// the next good hello. It holds up to `maxAgents` agents, one stop each at its first press's time, so
/// stopping A and B leaves C running. A stop-all, or a ninth agent, turns it into one stop-all (at the
/// first press's time), because stopping more is safe and stopping less is not.
struct StopOutbox {
    static let maxAgents = 8

    private var agents: [(agent: String, tNs: UInt64)] = []
    private var firstNs: UInt64?
    private var all = false

    mutating func hold(agent: String?, tNs: UInt64) {
        if firstNs == nil { firstNs = tNs }
        guard !all else { return }
        guard let agent else {
            all = true
            return
        }
        guard !agents.contains(where: { $0.agent == agent }) else { return }
        guard agents.count < Self.maxAgents else {
            all = true
            return
        }
        agents.append((agent, tNs))
    }

    /// The stops to send, in the order they were pressed, and empties the outbox.
    mutating func take() -> [ShellMsg] {
        defer {
            agents = []
            firstNs = nil
            all = false
        }
        guard let firstNs else { return [] }
        if all { return [.uiStop(agent: nil, tNs: firstNs)] }
        return agents.map { .uiStop(agent: $0.agent, tNs: $0.tNs) }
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

    /// The core may have been running before the shell launched.
    var peerPid: Int32? {
        lock.lock(); defer { lock.unlock() }
        var pid: Int32 = 0
        var size = socklen_t(MemoryLayout<Int32>.size)
        guard ready, fd >= 0, getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &size) == 0,
              pid > 1 else { return nil }
        return pid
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
        for stop in outbox.take() {
            guard let frame = try? tryEncodeFrame(.json(ProtoCoding.encode(stop))) else { continue }
            flushed = buffer.push(frame, audio: false) || flushed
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
    static let notConnected = "Wingsuit isn't working right now, so that didn't go through"
    static let mismatch = "Wingsuit needs a reinstall: its parts don't match."
    static let pathTooLong = "Wingsuit can't start: your home folder's path is too long."

    /// After a send: the notice for a message the user made that was dropped. Background traffic
    /// (transcripts, activity, OCR, doctor and model requests, intents, mic.closed) and anything the app sent on its own
    /// (`userInitiated` false: a hands-free timeout's toggle) are dropped quietly.
    static func bar(after msg: ShellMsg, delivered: Bool, userInitiated: Bool) -> BarState? {
        guard !delivered, userInitiated else { return nil }
        switch msg {
        case .uiAnswer, .uiConsent, .userTyped, .userTask, .uiPause, .uiResume, .uiAllowForeground, .settingsSet, .keysSet, .keysRename, .hotkey,
             .uiStop, .uiRetryModel, .modelsUseLocal, .memoryForget:
            return BarState(kind: .waiting, text: notConnected)
        case .hello, .transcriptPartial, .transcriptFinal, .userActivity, .userDismiss, .ocrResult, .doctorRequest, .uiIntent,
             .micClosed, .modelsRequest:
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

/// Retry delays for launching the core: 1, 2, 4 … 30 s. They start over after a connection that
/// held: a core that says hello and dies at once keeps waiting longer.
struct Backoff {
    static let maxSeconds: TimeInterval = 30
    /// How long a connection must hold before the delays start over.
    static let stableSeconds: TimeInterval = 5
    private var attempt = 0

    mutating func next() -> TimeInterval {
        defer { attempt += 1 }
        return min(Self.maxSeconds, pow(2, Double(min(attempt, 16))))
    }

    mutating func reset() {
        attempt = 0
    }
}

/// What the core launcher does next. Pure: `CoreLauncher` runs the effects.
///
/// Every launch goes through `decide`: the first look (1 s after the app starts), each retry and each
/// exit of a core we started. Nothing happens while a core is connected, whoever started it.
/// - An exit with `alreadyRunningStatus` means another core holds the socket (one we can't talk to,
///   or one still shutting down): stop launching. Only a later connect, then a drop, starts again.
/// - A core of another version (`.mismatch`) or a socket that can't work (`.failed`) stops it too.
/// - No bundled core (a dev run): say so once and never look again. There is nothing to launch.
struct LaunchPlan {
    /// `wingsuit run` exits with this when another core already serves the socket (Rust
    /// `wingsuit_core::server::ALREADY_RUNNING_EXIT`; a test keeps the two equal).
    static let alreadyRunningStatus: Int32 = 3

    enum Trigger: Equatable {
        /// The first look or a later retry came due.
        case retryFired
        /// A core we started ended with this status (`exitStatus`).
        case exited(status: Int32)
    }

    enum SpawnOutcome: Equatable {
        case started
        /// No bundled core next to the app: nothing to launch in this run.
        case noCore
        /// It could not start this time (the socket directory, the exec).
        case failed
    }

    enum Effect: Equatable {
        /// Fire `.retryFired` after this many seconds. At most one waits at a time.
        case schedule(TimeInterval)
        case cancelRetry
        /// Start the bundled core, then report `spawned(_:)`.
        case spawn
        /// Log, once per app run, that there is no bundled core.
        case reportNoCore
    }

    /// A retry is scheduled and has not fired or been cancelled.
    private(set) var retryPending = false
    private var started = false
    private var stopping = false
    /// A core of another version answers, or the socket can't work: launching more won't help.
    private var halted = false
    /// Our core exited `alreadyRunningStatus`: another core holds the socket.
    private var yielded = false
    private var noCore = false
    private var backoff = Backoff()
    /// When the connection that is up now came up (seconds on the one clock).
    private var connectedAt: TimeInterval?

    private var blocked: Bool { !started || stopping || halted || yielded || noCore }

    /// The app started: look after `delay` seconds.
    mutating func start(after delay: TimeInterval) -> [Effect] {
        started = true
        return schedule(delay)
    }

    /// The one launch decision: the first look, every retry and every exit of our core.
    mutating func decide(_ trigger: Trigger, connected: Bool, coreRunning: Bool) -> [Effect] {
        if trigger == .retryFired { retryPending = false }
        guard !connected, !blocked else { return [] }
        switch trigger {
        case .retryFired:
            // Ours is still starting: leave it alone and look again later.
            return coreRunning ? schedule() : [.spawn]
        case .exited(status: Self.alreadyRunningStatus):
            yielded = true
            return cancel()
        case .exited:
            return schedule()
        }
    }

    /// What `.spawn` did.
    mutating func spawned(_ outcome: SpawnOutcome) -> [Effect] {
        switch outcome {
        case .started, .failed:
            return schedule()
        case .noCore:
            noCore = true
            return cancel() + [.reportNoCore]
        }
    }

    /// The connection changed, at `now`. Connected cancels the retry and lifts a status-3 or version
    /// stop; a drop then retries. The backoff starts over only when the connection that dropped
    /// lasted `Backoff.stableSeconds`.
    mutating func linkChanged(_ state: CoreConnection.State, at now: TimeInterval) -> [Effect] {
        switch state {
        case .connected:
            halted = false
            yielded = false
            connectedAt = now
            return cancel()
        case .disconnected:
            if let since = connectedAt, now - since >= Backoff.stableSeconds { backoff.reset() }
            connectedAt = nil
            return schedule()
        case .mismatch, .failed:
            halted = true
            return cancel()
        }
    }

    /// The app is quitting: no more launches.
    mutating func terminate() -> [Effect] {
        stopping = true
        return cancel()
    }

    /// The status a launcher sees for a core's end. A signal reads as 128 + its number, as in a shell,
    /// so a core killed by SIGQUIT (3) is never taken for `alreadyRunningStatus`.
    static func exitStatus(reason: Process.TerminationReason, status: Int32) -> Int32 {
        reason == .uncaughtSignal ? 128 + status : status
    }

    /// One retry after `delay`, or the next backoff step, unless one already waits or launching is
    /// stopped. The backoff advances only when a retry is scheduled.
    private mutating func schedule(_ delay: TimeInterval? = nil) -> [Effect] {
        guard !blocked, !retryPending else { return [] }
        retryPending = true
        return [.schedule(delay ?? backoff.next())]
    }

    private mutating func cancel() -> [Effect] {
        guard retryPending else { return [] }
        retryPending = false
        return [.cancelRetry]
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
/// (whoever started that core), and when a core it started exits. `LaunchPlan` decides; this runs it.
/// A core that exits 3 (another core holds the socket) stops the launches until a core connects and
/// drops again. A core of another version stops them too: reinstalling fixes it.
/// The core is a child process, so it runs on Wingsuit.app's permission grants.
final class CoreLauncher {
    enum SpawnResult {
        case started(CoreProcess)
        /// No bundled core next to the app (a dev run).
        case noCore
        /// It could not start this time.
        case failed
    }

    /// Starts a core on `socketPath`; `onExit` gets its status (`LaunchPlan.exitStatus`, on the main queue).
    typealias Spawn = (_ socketPath: String, _ onExit: @escaping (Int32) -> Void) -> SpawnResult
    /// Runs `work` after `delay` seconds; the returned closure cancels it.
    typealias Schedule = (_ delay: TimeInterval, _ work: @escaping () -> Void) -> () -> Void

    private let log = Log("core")
    private let spawn: Spawn
    private let schedule: Schedule
    /// Seconds on the one clock.
    private let now: () -> TimeInterval
    private weak var link: CoreLink?
    private var process: CoreProcess?
    /// Which launch `process` is, so a stale exit is ignored.
    private var generation = 0
    private var plan = LaunchPlan()
    private var cancelPending: (() -> Void)?

    init(spawn: @escaping Spawn = CoreLauncher.spawnBundledCore, schedule: @escaping Schedule = CoreLauncher.onMain,
         now: @escaping () -> TimeInterval = { TimeInterval(nowNs()) / 1e9 }) {
        self.spawn = spawn
        self.schedule = schedule
        self.now = now
    }

    static func arguments(socketPath: String) -> [String] {
        ["run", "--socket", socketPath]
    }

    /// The core's environment: this app's, with an allocator that hands freed memory back to macOS.
    /// By default macOS keeps large freed blocks for reuse, so ten full-size screenshots left the core
    /// 44 MB bigger for good. With this they leave nothing, at the same speed.
    static func environment(_ own: [String: String] = ProcessInfo.processInfo.environment) -> [String: String] {
        ["MallocSpaceEfficient": "1"].merging(own) { $1 }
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
        run(plan.start(after: delay))
    }

    /// The connection changed: connected stops the retries; a drop retries.
    func linkChanged(_ state: CoreConnection.State) {
        run(plan.linkChanged(state, at: now()))
    }

    /// An update waits only for the child this launcher owns.
    var ownedPID: pid_t? {
        guard let child = process as? Process, child.isRunning else { return nil }
        return child.processIdentifier
    }

    /// Stops a core this app launched (not one started from a terminal), and every retry.
    func terminate() {
        run(plan.terminate())
        guard let p = process, p.isRunning else { return }
        p.terminate()
    }

    private var connected: Bool { link?.isConnected ?? false }

    private func run(_ effects: [LaunchPlan.Effect]) {
        for effect in effects {
            switch effect {
            case let .schedule(delay):
                cancelPending = schedule(delay) { [weak self] in self?.fired() }
            case .cancelRetry:
                cancelPending?()
                cancelPending = nil
            case .spawn:
                run(plan.spawned(launch()))
            case .reportNoCore:
                log.notice("no bundled core next to the app; start one with `wingsuit run`")
            }
        }
    }

    private func fired() {
        cancelPending = nil
        run(plan.decide(.retryFired, connected: connected, coreRunning: process?.isRunning == true))
    }

    private func launch() -> LaunchPlan.SpawnOutcome {
        guard let link else { return .failed }
        generation += 1
        let launch = generation
        switch spawn(link.socketPath, { [weak self] status in self?.exited(launch, status: status) }) {
        case let .started(p):
            process = p
            return .started
        case .noCore:
            return .noCore
        case .failed:
            return .failed
        }
    }

    private func exited(_ launch: Int, status: Int32) {
        guard launch == generation else { return }
        process = nil
        if status == LaunchPlan.alreadyRunningStatus {
            log.notice("core exited \(status): another core already serves the socket")
        } else {
            log.error("core exited (status \(status))")
        }
        run(plan.decide(.exited(status: status), connected: connected, coreRunning: false))
    }

    /// `DispatchQueue.main.asyncAfter`, cancellable.
    static func onMain(_ delay: TimeInterval, _ work: @escaping () -> Void) -> () -> Void {
        let item = DispatchWorkItem(block: work)
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: item)
        return { item.cancel() }
    }

    /// The real spawn: the bundled core next to the app's executable.
    static func spawnBundledCore(socketPath: String, onExit: @escaping (Int32) -> Void) -> SpawnResult {
        let log = Log("core")
        guard (try? CoreConnection.validate(socketPath: socketPath)) != nil else { return .failed }
        guard let exe = Bundle.main.executableURL else { return .noCore }
        let core = CoreLauncher.coreURL(nextTo: exe)
        guard FileManager.default.isExecutableFile(atPath: core.path) else { return .noCore }
        do {
            try CoreLauncher.prepareSocketDirectory(for: socketPath)
        } catch {
            log.error("could not create the socket directory: \(error)")
            return .failed
        }
        let p = Process()
        p.executableURL = core
        p.arguments = CoreLauncher.arguments(socketPath: socketPath)
        p.environment = CoreLauncher.environment()
        p.terminationHandler = { dead in
            let status = LaunchPlan.exitStatus(reason: dead.terminationReason, status: dead.terminationStatus)
            DispatchQueue.main.async { onExit(status) }
        }
        do {
            try p.run()
            log.info("launched core pid \(p.processIdentifier)")
            return .started(p)
        } catch {
            log.error("could not launch core: \(error)")
            return .failed
        }
    }
}

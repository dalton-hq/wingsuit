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

final class CoreConnection {
    let socketPath: String
    let appVersion: String
    /// Every decoded core message, on `callbackQueue` (main by default).
    var onMessage: (CoreMsg) -> Void = { _ in }
    /// true when connected (after hello is sent), false when the connection drops.
    var onState: (Bool) -> Void = { _ in }
    var callbackQueue: DispatchQueue = .main
    /// How long to wait between connection attempts.
    var retryInterval: TimeInterval = 0.5

    private let log = Log("core")
    private let lock = NSLock()
    private var fd: Int32 = -1
    private var running = false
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

    var isConnected: Bool {
        lock.lock(); defer { lock.unlock() }
        return fd >= 0
    }

    /// Starts connecting in the background, retrying every `retryInterval` until the core answers,
    /// and again whenever the connection drops. Calling it twice does nothing.
    func connect() {
        do {
            try CoreConnection.validate(socketPath: socketPath)
        } catch {
            log.error("socket path too long (\(socketPath.utf8.count) bytes): \(socketPath)")
            return
        }
        lock.lock()
        if running { lock.unlock(); return }
        running = true
        lock.unlock()
        let thread = Thread { [weak self] in self?.run() }
        thread.name = "dev.wingsuit.core.read"
        thread.start()
    }

    /// Stops retrying and closes the socket.
    func close() {
        lock.lock()
        running = false
        let open = fd
        lock.unlock()
        if open >= 0 { shutdown(open, SHUT_RDWR) }
        wake.signal()
    }

    func send(_ msg: ShellMsg) {
        let frame: Data
        do {
            frame = try tryEncodeFrame(.json(try ProtoCoding.encode(msg)))
        } catch {
            log.error("dropping \(msg.typeName): \(error)")
            return
        }
        write(frame)
    }

    func sendAudio(tNs: UInt64, samples: [Int16]) {
        guard let frame = try? tryEncodeFrame(.audio(tNs: tNs, samples: samples)) else { return }
        write(frame)
    }

    // MARK: - Internals

    private var isRunning: Bool {
        lock.lock(); defer { lock.unlock() }
        return running
    }

    private func run() {
        while isRunning {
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
                break
            }
            log.info("connected to \(socketPath)")
            send(.hello(protocol: protocolVersion, appVersion: appVersion))
            deliverState(true)
            readLoop(sock)
            lock.lock()
            fd = -1
            lock.unlock()
            // Close on the write queue, so no pending write lands on a reused descriptor number.
            writeQueue.sync { _ = Darwin.close(sock) }
            log.info("disconnected from \(socketPath)")
            deliverState(false)
            if isRunning { _ = wake.wait(timeout: .now() + retryInterval) }
        }
    }

    private func readLoop(_ sock: Int32) {
        var decoder = FrameDecoder()
        var buf = [UInt8](repeating: 0, count: 64 * 1024)
        while true {
            let n = buf.withUnsafeMutableBytes { read(sock, $0.baseAddress, $0.count) }
            if n < 0 && errno == EINTR { continue }
            if n <= 0 { return }
            decoder.push(Data(buf[0..<n]))
            do {
                while let frame = try decoder.next() {
                    guard case let .json(data) = frame else { continue }  // the core sends no audio
                    do {
                        let msg = try ProtoCoding.decode(CoreMsg.self, from: data)
                        callbackQueue.async { [weak self] in self?.onMessage(msg) }
                    } catch {
                        log.error("bad core message: \(error)")
                    }
                }
            } catch {
                log.error("frame stream out of sync: \(error)")
                return
            }
        }
    }

    private func deliverState(_ up: Bool) {
        callbackQueue.async { [weak self] in self?.onState(up) }
    }

    private func write(_ frame: Data) {
        writeQueue.async { [weak self] in
            guard let self else { return }
            self.lock.lock()
            let sock = self.fd
            self.lock.unlock()
            guard sock >= 0 else { return }  // not connected: drop, like a dropped mic frame
            frame.withUnsafeBytes { raw in
                var offset = 0
                while offset < raw.count {
                    let n = Darwin.write(sock, raw.baseAddress! + offset, raw.count - offset)
                    if n < 0 && errno == EINTR { continue }
                    if n <= 0 { return }  // the reader sees the drop and reconnects
                    offset += n
                }
            }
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

/// Starts the bundled core (`Contents/MacOS/wingsuit-core run --socket <path>`) when no core answers.
/// The core is a child process, so it runs on Wingsuit.app's permission grants.
final class CoreLauncher {
    private let log = Log("core")
    private var process: Process?

    static func arguments(socketPath: String) -> [String] {
        ["run", "--socket", socketPath]
    }

    /// The core binary sits next to the app's executable in Contents/MacOS.
    static func coreURL(nextTo executable: URL) -> URL {
        executable.deletingLastPathComponent().appendingPathComponent("wingsuit-core")
    }

    /// After `delay` seconds, launches the core unless `connection` is up by then.
    func launchIfNoCore(_ connection: CoreConnection, after delay: TimeInterval = 1.0) {
        DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
            guard let self, !connection.isConnected else { return }
            self.launch(socketPath: connection.socketPath)
        }
    }

    func launch(socketPath: String) {
        guard process?.isRunning != true else { return }
        guard let exe = Bundle.main.executableURL else { return }
        let core = CoreLauncher.coreURL(nextTo: exe)
        guard FileManager.default.isExecutableFile(atPath: core.path) else {
            log.notice("no bundled core at \(core.path); start one with `wingsuit run`")
            return
        }
        try? FileManager.default.createDirectory(
            atPath: (socketPath as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        let p = Process()
        p.executableURL = core
        p.arguments = CoreLauncher.arguments(socketPath: socketPath)
        do {
            try p.run()
            process = p
            log.info("launched core pid \(p.processIdentifier)")
        } catch {
            log.error("could not launch core: \(error)")
        }
    }

    /// Stops a core this app launched (not one started from a terminal).
    func terminate() {
        guard let p = process, p.isRunning else { return }
        p.terminate()
    }
}

import Foundation
import os

/// Logging for the shell. Everything goes to the unified log under subsystem `dev.wingsuit.app`
/// (read it with `log stream --predicate 'subsystem == "dev.wingsuit.app"'`). Set `WINGSUIT_LOG_STDERR=1`
/// to also echo each line to stderr. Messages stay private in the unified log: they can hold transcripts.
struct Log {
    enum Level: String {
        case debug, info, notice, error
    }

    static let subsystem = "dev.wingsuit.app"
    static let echoToStderr = ProcessInfo.processInfo.environment["WINGSUIT_LOG_STDERR"] == "1"

    let category: String
    private let logger: Logger

    init(_ category: String) {
        self.category = category
        self.logger = Logger(subsystem: Log.subsystem, category: category)
    }

    /// The stderr form of one log line.
    static func line(_ level: Level, category: String, _ message: String) -> String {
        "wingsuit[\(category)] \(level.rawValue): \(message)"
    }

    func debug(_ message: String) { write(.debug, message) }
    func info(_ message: String) { write(.info, message) }
    func notice(_ message: String) { write(.notice, message) }
    func error(_ message: String) { write(.error, message) }

    private func write(_ level: Level, _ message: String) {
        switch level {
        case .debug: logger.debug("\(message, privacy: .private)")
        case .info: logger.info("\(message, privacy: .private)")
        case .notice: logger.notice("\(message, privacy: .private)")
        case .error: logger.error("\(message, privacy: .private)")
        }
        if Log.echoToStderr {
            FileHandle.standardError.write(Data((Log.line(level, category: category, message) + "\n").utf8))
        }
    }
}

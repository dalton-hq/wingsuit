import Foundation

/// Construct all asset URLs here. Never follow an arbitrary URL from release metadata.
struct AppRelease: Equatable, Sendable {
    let version: String
    let tag: String
    var hasCompact = false

    func archiveURL(compact: Bool) -> URL {
        let suffix = compact ? "-compact" : ""
        return URL(string: "https://github.com/dalton-hq/wingsuit/releases/download/\(tag)/Wingsuit-\(version)-macOS-arm64\(suffix).zip")!
    }
}

enum ReleaseFeed {
    private static let endpoint = URL(string: "https://api.github.com/repos/dalton-hq/wingsuit/releases/latest")!

    private enum Problem: LocalizedError {
        case unavailable, invalid, incomplete, tooLarge, request, signature

        var errorDescription: String? {
            switch self {
            case .unavailable: return "Updates aren’t available yet. Try again later."
            case .invalid: return "Couldn’t read the update details. Try again later."
            case .incomplete: return "The update isn’t ready yet. Try again later."
            case .tooLarge: return "The download was larger than expected."
            case .request: return "Couldn’t get the update. Try again later."
            case .signature: return "Couldn’t verify this update. Try again later."
            }
        }
    }

    static func latest(installed: String) async throws -> AppRelease? {
        try parse(await fetch(endpoint, limit: 1_048_576), installed: installed)
    }

    // Leave room for releases that include the local runtimes in the app.
    static let archiveLimit = 512 * 1_048_576

    static func download(_ url: URL, to file: URL, progress: (DownloadProgress) -> Void) async throws -> Data {
        let sig = try signature(await fetch(url.appendingPathExtension("sig"), limit: 256))
        try await fetchArchive(url, to: file, limit: archiveLimit, progress: progress)
        return sig
    }

    private struct Release: Decodable {
        let tagName: String
        let draft, prerelease: Bool
        let assets: [Asset]

        struct Asset: Decodable {
            let name, state, browserDownloadUrl: String
        }
    }

    /// Accept exactly three decimal components. Previews, leading zeros, signs and
    /// non-numeric tags must never turn into plausible versions or URL components.
    private static func parts(_ version: String) throws -> [UInt] {
        let parts = version.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 3 else { throw Problem.invalid }
        return try parts.map {
            guard let n = UInt($0), String(n) == $0 else { throw Problem.invalid }
            return n
        }
    }

    static func newer(_ version: String, than installed: String) throws -> Bool {
        try parts(installed).lexicographicallyPrecedes(parts(version))
    }

    static func parse(_ data: Data, installed: String) throws -> AppRelease? {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        guard let release = try? decoder.decode(Release.self, from: data),
              !release.draft, !release.prerelease else { throw Problem.invalid }
        let tag = release.tagName
        let version = tag.hasPrefix("v") ? String(tag.dropFirst()) : tag
        guard try newer(version, than: installed) else { return nil }

        func uploaded(_ archive: URL) -> Bool {
            [archive, archive.appendingPathExtension("sig")].allSatisfy { url in
                let matches = release.assets.filter { $0.name == url.lastPathComponent }
                return matches.count == 1 && matches[0].state == "uploaded"
                    && matches[0].browserDownloadUrl == url.absoluteString
            }
        }
        var update = AppRelease(version: version, tag: tag)
        guard uploaded(update.archiveURL(compact: false)) else { throw Problem.incomplete }
        update.hasCompact = uploaded(update.archiveURL(compact: true))
        return update
    }

    static func signature(_ data: Data) throws -> Data {
        let text = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .newlines)
        guard let bytes = Data(base64Encoded: text), bytes.count == 64 else { throw Problem.signature }
        return bytes
    }

    static func allowsRedirect(to url: URL) -> Bool {
        url.scheme == "https" && url.user == nil && url.password == nil && url.port == nil
            && (url.host == "github.com" || url.host == "release-assets.githubusercontent.com")
    }

    static func fetch(_ url: URL, limit: Int, config: URLSessionConfiguration = .ephemeral) async throws -> Data {
        try await stream(url, limit: limit, config: config, timeout: 30)
    }

    static func fetchArchive(_ url: URL, to file: URL, limit: Int,
                             config: URLSessionConfiguration = .ephemeral,
                             progress: (DownloadProgress) -> Void = { _ in }) async throws {
        try Data().write(to: file, options: .withoutOverwriting)
        do {
            let output = try FileHandle(forWritingTo: file)
            _ = try await stream(url, limit: limit, config: config, timeout: 30 * 60,
                                 output: output, progress: progress)
        } catch {
            try? FileManager.default.removeItem(at: file)
            throw error
        }
    }

    private static func stream(_ url: URL, limit: Int, config: URLSessionConfiguration, timeout: TimeInterval,
                               output: FileHandle? = nil,
                               progress: (DownloadProgress) -> Void = { _ in }) async throws -> Data {
        try Task.checkCancellation()
        guard url == endpoint || (url.host == "github.com" && allowsRedirect(to: url)) else { throw Problem.request }
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.urlCache = nil
        config.timeoutIntervalForResource = timeout
        let transfer = Transfer(limit: limit, output: output)
        let session = URLSession(configuration: config, delegate: transfer, delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        var request = URLRequest(url: url)
        request.setValue("Wingsuit-Updater", forHTTPHeaderField: "User-Agent")
        if url == endpoint { request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept") }
        session.dataTask(with: request).resume()
        // Keep callbacks on the caller's task. Cancellation also wakes a stalled download.
        for try await value in transfer.updates.stream {
            try Task.checkCancellation()
            progress(value)
        }
        try Task.checkCancellation()
        return transfer.body
    }

    /// URLSession serializes these callbacks on its private delegate queue. Only small
    /// metadata responses accumulate in memory, read by the caller after completion.
    private final class Transfer: NSObject, URLSessionDataDelegate, @unchecked Sendable {
        let updates = AsyncThrowingStream.makeStream(of: DownloadProgress.self, bufferingPolicy: .bufferingNewest(4))
        private let limit: Int
        private let output: FileHandle?
        private var meter: DownloadMeter?
        private(set) var body = Data()
        private var failure: Error?

        init(limit: Int, output: FileHandle?) {
            self.limit = limit
            self.output = output
        }

        func urlSession(_ session: URLSession, task: URLSessionTask,
                        willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest) async -> URLRequest? {
            guard task.originalRequest?.url?.host == "github.com", let url = request.url,
                  allowsRedirect(to: url) else { return nil }
            return request
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse,
                        completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
            let status = (response as? HTTPURLResponse)?.statusCode
            // A multipart response must never reset the byte limit.
            if meter != nil || response.mimeType?.hasPrefix("multipart/") == true { failure = Problem.request }
            else if status == 404, dataTask.originalRequest?.url == endpoint { failure = Problem.unavailable }
            else if status != 200 { failure = Problem.request }
            else if response.expectedContentLength > limit { failure = Problem.tooLarge }
            guard failure == nil else { return completionHandler(.cancel) }

            let size = response.expectedContentLength
            let start = nowNs()
            let transfer = DownloadMeter(total: size > 0 ? Int(size) : nil, start: start)
            meter = transfer
            if output != nil { updates.continuation.yield(transfer.progress(at: start)) }
            completionHandler(.allow)
        }

        func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
            guard failure == nil else { return }
            do {
                // Length may be missing or describe compressed bytes. Check before writing.
                guard let received = meter?.received else { throw Problem.request }
                guard data.count <= limit - received else { throw Problem.tooLarge }
                if let output { try output.write(contentsOf: data) }
                else { body.append(data) }
                if let value = meter?.record(data.count, at: nowNs()), output != nil {
                    updates.continuation.yield(value)
                }
            } catch {
                failure = error
                dataTask.cancel()
            }
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            do {
                try output?.close()
                if let error = failure ?? error { throw error }
                guard let meter else { throw Problem.request }
                if output != nil { updates.continuation.yield(meter.progress(at: nowNs())) }
                updates.continuation.finish()
            } catch {
                updates.continuation.finish(throwing: error)
            }
        }
    }
}

struct DownloadProgress: Equatable, Sendable {
    let received: Int
    let total: Int?
    var bytesPerSecond: Int? = nil

    var fraction: Double? { total.map { min(1, Double(received) / Double($0)) } }
}

/// Report the first bytes promptly, then at most four times a second. The rate is
/// the average since the response headers arrived, excluding the signature request.
struct DownloadMeter {
    let total: Int?
    let start: UInt64
    private var lastReport: UInt64?
    private(set) var received = 0

    init(total: Int?, start: UInt64) {
        self.total = total
        self.start = start
    }

    func progress(at now: UInt64) -> DownloadProgress {
        let elapsed = now - start
        let rate = elapsed >= 500_000_000 ? Int(Double(received) * 1e9 / Double(elapsed)) : nil
        return DownloadProgress(received: received, total: total, bytesPerSecond: rate)
    }

    mutating func record(_ bytes: Int, at now: UInt64) -> DownloadProgress? {
        received += bytes
        if let total, received >= total { return nil }
        if let lastReport, now - lastReport < 250_000_000 { return nil }
        lastReport = now
        return progress(at: now)
    }
}

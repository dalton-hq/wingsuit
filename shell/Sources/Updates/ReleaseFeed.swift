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

    static func download(_ url: URL, to file: URL, progress: (Double) -> Void) async throws -> Data {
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

    /// The metadata endpoint is fixed. Only downloads can redirect to GitHub's asset store.
    private final class Redirects: NSObject, URLSessionTaskDelegate {
        func urlSession(_ session: URLSession, task: URLSessionTask,
                        willPerformHTTPRedirection response: HTTPURLResponse,
                        newRequest request: URLRequest) async -> URLRequest? {
            guard task.originalRequest?.url?.host == "github.com", let url = request.url,
                  allowsRedirect(to: url) else { return nil }
            return request
        }
    }

    static func fetch(_ url: URL, limit: Int, config: URLSessionConfiguration = .ephemeral) async throws -> Data {
        var data = Data()
        try await stream(url, limit: limit, config: config, timeout: 30) { data.append($0) }
        return data
    }

    static func fetchArchive(_ url: URL, to file: URL, limit: Int,
                             config: URLSessionConfiguration = .ephemeral,
                             progress: (Double) -> Void = { _ in }) async throws {
        try Data().write(to: file, options: .withoutOverwriting)
        do {
            let output = try FileHandle(forWritingTo: file)
            defer { try? output.close() }
            try await stream(url, limit: limit, config: config, timeout: 30 * 60, progress: progress) {
                try output.write(contentsOf: $0)
            }
        } catch {
            try? FileManager.default.removeItem(at: file)
            throw error
        }
    }

    private static func stream(_ url: URL, limit: Int, config: URLSessionConfiguration, timeout: TimeInterval,
                               progress: (Double) -> Void = { _ in },
                               receive: (Data) throws -> Void) async throws {
        try Task.checkCancellation()
        guard url == endpoint || (url.host == "github.com" && allowsRedirect(to: url)) else { throw Problem.request }
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.urlCache = nil
        config.timeoutIntervalForResource = timeout
        let session = URLSession(configuration: config)
        defer { session.invalidateAndCancel() }
        var request = URLRequest(url: url)
        request.setValue("Wingsuit-Updater", forHTTPHeaderField: "User-Agent")
        if url == endpoint { request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept") }
        let (bytes, response) = try await session.bytes(for: request, delegate: Redirects())
        let status = (response as? HTTPURLResponse)?.statusCode
        if status == 404, url == endpoint { throw Problem.unavailable }
        guard status == 200 else { throw Problem.request }
        let total = response.expectedContentLength
        guard total <= limit else { throw Problem.tooLarge }
        // Show at most one update per percentage point, reserving 100% for a finished stream.
        var percent = 0
        if total > 0 { progress(0) }
        // Content-Length can be absent or refer to compressed bytes. Enforce the limit while reading.
        let chunkSize = 64 * 1024
        var chunk = [UInt8]()
        chunk.reserveCapacity(chunkSize)
        var count = 0
        for try await byte in bytes {
            guard count < limit else { throw Problem.tooLarge }
            count += 1
            chunk.append(byte)
            if chunk.count == chunkSize {
                try Task.checkCancellation()
                try receive(Data(chunk))
                chunk.removeAll(keepingCapacity: true)
                if total > 0 {
                    let next = min(count * 100 / Int(total), 99)
                    if next > percent {
                        percent = next
                        progress(Double(percent) / 100)
                    }
                }
            }
        }
        try Task.checkCancellation()
        if !chunk.isEmpty { try receive(Data(chunk)) }
        if total > 0 { progress(1) }
    }
}

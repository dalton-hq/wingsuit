import Foundation

/// Only the version and tag cross the boundary from GitHub. Build both download URLs here.
struct AppRelease: Equatable, Sendable {
    let version: String
    let tag: String

    fileprivate var archiveURL: URL {
        URL(string: "https://github.com/dalton-hq/wingsuit/releases/download/\(tag)/Wingsuit-\(version)-macOS-arm64.zip")!
    }
    fileprivate var signatureURL: URL { archiveURL.appendingPathExtension("sig") }
}

enum ReleaseFeed {
    private static let endpoint = URL(string: "https://api.github.com/repos/dalton-hq/wingsuit/releases/latest")!

    private enum Problem: LocalizedError {
        case unavailable, invalid, incomplete, tooLarge, request, signature

        var errorDescription: String? {
            switch self {
            case .unavailable: return "No public release is available on GitHub yet."
            case .invalid: return "Couldn’t read the Wingsuit release version."
            case .incomplete: return "This release is missing the Mac download or its signature."
            case .tooLarge: return "The download was larger than expected."
            case .request: return "Couldn’t get the update from GitHub. Try again later."
            case .signature: return "The update signature is invalid."
            }
        }
    }

    static func latest(installed: String) async throws -> AppRelease? {
        try parse(await fetch(endpoint, limit: 1_048_576), installed: installed)
    }

    static func download(_ release: AppRelease) async throws -> (archive: Data, signature: Data) {
        let sig = try signature(await fetch(release.signatureURL, limit: 256))
        return (try await fetch(release.archiveURL, limit: 128 * 1_048_576), sig)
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

        let update = AppRelease(version: version, tag: tag)
        for url in [update.archiveURL, update.signatureURL] {
            let matches = release.assets.filter { $0.name == url.lastPathComponent }
            guard matches.count == 1, matches[0].state == "uploaded",
                  matches[0].browserDownloadUrl == url.absoluteString else { throw Problem.incomplete }
        }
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
        try Task.checkCancellation()
        guard url == endpoint || (url.host == "github.com" && allowsRedirect(to: url)) else { throw Problem.request }
        config.httpCookieStorage = nil
        config.urlCredentialStorage = nil
        config.urlCache = nil
        config.timeoutIntervalForResource = url == endpoint ? 30 : 300
        let session = URLSession(configuration: config)
        defer { session.invalidateAndCancel() }
        var request = URLRequest(url: url)
        request.setValue("Wingsuit-Updater", forHTTPHeaderField: "User-Agent")
        if url == endpoint { request.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept") }
        let (bytes, response) = try await session.bytes(for: request, delegate: Redirects())
        let status = (response as? HTTPURLResponse)?.statusCode
        if status == 404, url == endpoint { throw Problem.unavailable }
        guard status == 200 else { throw Problem.request }
        guard response.expectedContentLength <= limit else { throw Problem.tooLarge }
        // Content-Length can be absent or refer to compressed bytes. Enforce the limit while reading.
        var data = Data()
        if response.expectedContentLength > 0 { data.reserveCapacity(Int(response.expectedContentLength)) }
        for try await byte in bytes {
            guard data.count < limit else { throw Problem.tooLarge }
            data.append(byte)
        }
        try Task.checkCancellation()
        return data
    }
}

import Foundation

/// Omit Content-Length by default. The body must enforce its own cap.
private final class FeedStub: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let url = request.url!
        let status = ["latest", "missing"].contains(url.lastPathComponent) ? 404 : 200
        let size = ["sized": 8 * 1_048_576, "stalled": 8 * 1_048_576, "oversized": 536_870_913][url.lastPathComponent]
        let headers = url.lastPathComponent == "multipart"
            ? ["Content-Type": "multipart/mixed; boundary=part"]
            : size.map { ["Content-Length": String($0)] }
        let response = HTTPURLResponse(url: url, statusCode: status, httpVersion: nil, headerFields: headers)!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        if url.lastPathComponent == "sized", let size {
            let chunk = Data(repeating: 42, count: 65_536)
            for _ in 0..<(size / chunk.count) {
                client?.urlProtocol(self, didLoad: chunk)
            }
            client?.urlProtocolDidFinishLoading(self)
            return
        }
        if url.lastPathComponent == "stalled" {
            client?.urlProtocol(self, didLoad: Data(repeating: 42, count: 1_048_576))
            return // The task must cancel without waiting for another byte.
        }
        if url.lastPathComponent == "partial" {
            client?.urlProtocol(self, didLoad: Data(repeating: 42, count: 65_536))
        }
        if url.lastPathComponent == "interrupted" {
            client?.urlProtocol(self, didLoad: Data("partial".utf8))
            client?.urlProtocol(self, didFailWithError: URLError(.networkConnectionLost))
            return
        }
        client?.urlProtocol(self, didLoad: Data("bo".utf8))
        client?.urlProtocol(self, didLoad: Data("dy".utf8))
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

func releaseFeedTests() {
    let path = "https://github.com/dalton-hq/wingsuit/releases/download/"
    func fixture(_ tag: String = "v1.10.0") -> String {
        let zip = "Wingsuit-1.10.0-macOS-arm64.zip"
        let url = "\(path)\(tag)/\(zip)"
        return """
        {"tag_name":"\(tag)","draft":false,"prerelease":false,"assets":[
          {"name":"\(zip)","state":"uploaded","browser_download_url":"\(url)"},
          {"name":"\(zip).sig","state":"uploaded","browser_download_url":"\(url).sig"}
        ]}
        """
    }

    test("releaseFeed compares stable versions numerically and never downgrades") {
        for tag in ["v1.10.0", "1.10.0"] {
            let data = Data(fixture(tag).utf8)
            let release = try ReleaseFeed.parse(data, installed: "1.9.99")
            expectEqual(release, AppRelease(version: "1.10.0", tag: tag))
            for current in ["1.10.0", "1.10.1", "2.0.0"] {
                expectEqual(try ReleaseFeed.parse(data, installed: current), nil)
            }
        }
    }

    func expectInvalid(_ json: String, installed: String = "1.0.0") {
        do {
            _ = try ReleaseFeed.parse(Data(json.utf8), installed: installed)
            expect(false, "invalid release was treated as an update or up to date: \(json), \(installed)")
        } catch {}
    }

    test("releaseFeed rejects previews, drafts and malformed versions, including the installed version") {
        let json = fixture()
        for bad in ["v1.10", "v1.10.0-rc1", "v1.10.0+build", "v01.10.0", "v1.10.0/", "v1.10.0\n", "v1.-1.0"] {
            expectInvalid(json, installed: String(bad.dropFirst()))
        }
        for bad in [json.replacingOccurrences(of: "draft\":false", with: "draft\":true"),
                    json.replacingOccurrences(of: "prerelease\":false", with: "prerelease\":true"),
                    fixture("v1.10.0-rc1"), fixture("vv1.10.0"), "{}"] {
            expectInvalid(bad)
        }
    }

    test("releaseFeed requires both uploaded assets for this exact release and repository") {
        for (from, to) in [(".zip.sig", ".zip.sha256"), ("arm64", "x86_64"), ("uploaded", "new"),
                           ("dalton-hq", "some-fork"), ("/v1.10.0/", "/v1.11.0/"), ("https:", "http:")] {
            expectInvalid(fixture().replacingOccurrences(of: from, with: to))
        }
    }

    test("releaseFeed offers a compact update only with an exact uploaded ZIP and signature pair") {
        let name = "Wingsuit-1.10.0-macOS-arm64-compact.zip"
        let url = path + "v1.10.0/" + name
        let archive = #"{"name":"\#(name)","state":"uploaded","browser_download_url":"\#(url)"}"#
        let sig = archive.replacingOccurrences(of: ".zip", with: ".zip.sig")
        func parse(_ assets: String) throws -> AppRelease? {
            let json = fixture().replacingOccurrences(of: "]}",
                with: ",\(assets)]}")
            return try ReleaseFeed.parse(Data(json.utf8), installed: "1.9.0")
        }
        let pair = archive + "," + sig
        expectEqual(try parse(pair)?.hasCompact, true)
        for incomplete in [archive, sig, pair + "," + sig, pair.replacingOccurrences(of: "uploaded", with: "new"),
                           pair.replacingOccurrences(of: "dalton-hq", with: "fork")] {
            expectEqual(try parse(incomplete)?.hasCompact, false)
        }
    }

    test("releaseFeed accepts only GitHub HTTPS asset redirects without credentials") {
        for url in ["https://release-assets.githubusercontent.com/asset?token=x", path + "v1.10.0/archive"] {
            expect(ReleaseFeed.allowsRedirect(to: URL(string: url)!), url)
        }
        for url in ["http://github.com", "https://github.com.example.org", "https://example.org@github.com",
                    "https://github.com:4430", "https://github.com@elsewhere.org", "file:///tmp/example"] {
            expect(!ReleaseFeed.allowsRedirect(to: URL(string: url)!), url)
        }
    }

    test("releaseFeed checks the signature format before downloading an archive") {
        let raw = Data(repeating: 1, count: 64)
        expectEqual(try ReleaseFeed.signature(Data((raw.base64EncodedString() + "\n").utf8)), raw)
        for bad in ["garbage", "", raw.dropFirst().base64EncodedString(), raw.base64EncodedString() + "extra"] {
            expect((try? ReleaseFeed.signature(Data(bad.utf8))) == nil, bad)
        }
    }

    test("releaseFeed distinguishes missing releases from current installs and caps streamed bodies") {
        let done = DispatchSemaphore(value: 0)
        Task.detached {
            defer { done.signal() }
            let api = URL(string: "https://api.github.com/repos/dalton-hq/wingsuit/releases/latest")!
            let asset = URL(string: path + "v1.10.0/archive")!
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [FeedStub.self]
            for (url, limit, result) in [(api, 4, "Updates aren’t available"), (asset, 3, "The download was larger"),
                                         (asset, 4, "body")] {
                do {
                    let bytes = try await ReleaseFeed.fetch(url, limit: limit, config: config)
                    expectEqual(String(decoding: bytes, as: UTF8.self), result)
                } catch {
                    expect(error.localizedDescription.hasPrefix(result), error.localizedDescription)
                }
            }
        }
        expect(done.wait(timeout: .now() + 5) == .success, "stub timed out")
    }

    test("update streams archives to disk and refuses oversize headers, bodies and HTTP errors") {
        expectEqual(ReleaseFeed.archiveLimit, 512 * 1_048_576)
        let done = DispatchSemaphore(value: 0)
        Task.detached {
            defer { done.signal() }
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [FeedStub.self]
            let fs = FileManager.default
            for (name, limit, expected) in [("archive", 4, "body"), ("archive", 3, "larger"),
                                             ("partial", 65_539, "larger"), ("multipart", 4, "Try again"),
                                             ("oversized", ReleaseFeed.archiveLimit, "larger"),
                                             ("missing", 4, "Try again")] {
                let url = URL(string: path + "v1.10.0/" + name)!
                let zip = fs.temporaryDirectory.appendingPathComponent(UUID().uuidString)
                defer { try? fs.removeItem(at: zip) }
                do {
                    try await ReleaseFeed.fetchArchive(url, to: zip, limit: limit, config: config)
                    expectEqual(try String(contentsOf: zip, encoding: .utf8), expected)
                } catch {
                    expect(error.localizedDescription.contains(expected), error.localizedDescription)
                    expect(!error.localizedDescription.contains("GitHub"), "hide the download service")
                    expect(!fs.fileExists(atPath: zip.path), "no partial archive after rejection")
                }
            }
        }
        expect(done.wait(timeout: .now() + 5) == .success, "download timed out")
    }

    func withDownload(_ name: String, _ body: @escaping (URL, URL, URLSessionConfiguration) async throws -> Void) {
        let done = DispatchSemaphore(value: 0)
        Task.detached {
            defer { done.signal() }
            let config = URLSessionConfiguration.ephemeral
            config.protocolClasses = [FeedStub.self]
            let fs = FileManager.default
            let url = URL(string: path + "v1.10.0/" + name)!
            let file = fs.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? fs.removeItem(at: file) }
            do { try await body(url, file, config) } catch { expect(false, error.localizedDescription) }
        }
        expect(done.wait(timeout: .now() + 5) == .success, "download timed out")
    }

    test("update download reports real bytes with and without a content length") {
        withDownload("archive") { url, file, config in
            var values = [DownloadProgress]()
            try await ReleaseFeed.fetchArchive(url, to: file, limit: ReleaseFeed.archiveLimit, config: config) {
                values.append($0)
            }
            expectEqual(values.last?.received, 4)
            expect(values.allSatisfy { $0.fraction == nil }, "no invented percentages for unknown sizes")
            expectEqual(try Data(contentsOf: file), Data("body".utf8))
        }
        withDownload("sized") { url, file, config in
            let size = 8 * 1_048_576
            var values = [DownloadProgress]()
            try await ReleaseFeed.fetchArchive(url, to: file, limit: ReleaseFeed.archiveLimit, config: config) {
                values.append($0)
            }
            expectEqual(values.first?.fraction, 0)
            expectEqual(values.last?.fraction, 1)
            expectEqual(values.last?.received, size)
            expect(values.allSatisfy { $0.total == size }, "consistent transfer size")
            expect(values.count <= 101, "coalesce fast chunks")
            expect(zip(values, values.dropFirst()).allSatisfy { $0.received < $1.received }, "progress always advances")
            expectEqual(try Data(contentsOf: file), Data(repeating: 42, count: size))
        }
    }

    test("update download measures speed over time and coalesces rapid chunks") {
        var meter = DownloadMeter(total: 8_000_000, start: 0)
        expectEqual(meter.record(1_000_000, at: 10_000_000)?.bytesPerSecond, nil)
        expectEqual(meter.record(10_000, at: 20_000_000), nil)
        let halfway = meter.record(2_990_000, at: 1_000_000_000)
        expectEqual(halfway?.fraction, 0.5)
        expectEqual(halfway?.bytesPerSecond, 4_000_000)
        expectEqual(meter.record(4_000_000, at: 2_000_000_000), nil, "reserve 100% for a successful response")
        expectEqual(meter.progress(at: 4_000_000_000).bytesPerSecond, 2_000_000, "include time through completion")
    }

    test("update download cleans up interrupted transfers and never overwrites an existing file") {
        withDownload("interrupted") { url, file, config in
            do {
                try await ReleaseFeed.fetchArchive(url, to: file, limit: 1024, config: config)
                expect(false, "lost connection reported success")
            } catch {
                expect(!FileManager.default.fileExists(atPath: file.path), "remove the truncated file")
            }
            let old = Data("existing".utf8)
            try old.write(to: file)
            do {
                try await ReleaseFeed.fetchArchive(url, to: file, limit: 1024, config: config)
                expect(false, "overwrote file")
            } catch {
                expectEqual(try Data(contentsOf: file), old)
            }
        }
    }

    test("cancelling a download after the first progress report removes the partial update") {
        withDownload("stalled") { url, file, config in
            do {
                try await ReleaseFeed.fetchArchive(url, to: file, limit: ReleaseFeed.archiveLimit, config: config) {
                    if $0.received > 0 { withUnsafeCurrentTask { $0?.cancel() } }
                    expect($0.fraction != 1, "never report completion after cancellation")
                }
                expect(false, "cancelled download completed")
            } catch {
                expect(Task.isCancelled, "cancelled from the progress callback")
                expect(!FileManager.default.fileExists(atPath: file.path), "no leftover archive")
            }
        }
    }
}

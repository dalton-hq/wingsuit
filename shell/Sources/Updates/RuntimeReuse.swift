import CryptoKit
import Foundation

/// A compact ZIP authenticates the exact bytes it leaves out in Wingsuit/Reuse.json.
/// Never copy whole directories, links, permissions or extended attributes from an old app.
enum RuntimeReuse {
    enum Mismatch: Error { case localFiles }

    private static let onnx = "Frameworks/libonnxruntime.dylib"
    private static let allowed: Set<String> = [
        onnx, "Frameworks/libmlx.dylib", "Frameworks/libmlxc.dylib",
        "Frameworks/libollama_xgrammar.dylib", "Helpers/ollama", "Helpers/llama-server", "Helpers/cua-driver",
        "Resources/mlx.metallib", "Resources/Speech/silero_vad.onnx", "Resources/Speech/smart-turn-v3.2-cpu.onnx",
    ]

    static func restore(_ stage: StagedUpdate) throws {
        // The parent can live under a system alias like /var. Refuse links inside it.
        let parent = open(stage.app.deletingLastPathComponent().path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
        guard parent >= 0 else { throw UpdateInstaller.Problem.location }
        defer { close(parent) }
        let manifest = stage.folder.appendingPathComponent("Wingsuit/Reuse.json")
        guard let data = try? Data(contentsOf: manifest, options: .mappedIfSafe), data.count <= 1_048_576,
              let files = try? JSONDecoder().decode([String: String].self, from: data),
              !files.isEmpty else { throw UpdateInstaller.Problem.invalid }
        // A later release can introduce a new helper. Install its full app instead.
        guard allowed.isSuperset(of: files.keys) else { throw Mismatch.localFiles }
        let tail = try onnxTail(in: parent, folder: stage.folder.lastPathComponent)
        guard tail.isEmpty || files[onnx] != nil else { throw UpdateInstaller.Problem.invalid }
        for (path, digest) in files {
            try Task.checkCancellation()
            let source = "Wingsuit.app/Contents/" + path
            let target = stage.folder.lastPathComponent + "/" + StagedUpdate.path + "/Contents/" + path
            let mode: mode_t = path.hasPrefix("Resources/") ? 0o644 : 0o755
            try copy(source, to: target, in: parent, mode: mode, digest: digest, tail: path == onnx ? tail : Data())
        }
    }

    // Local signing changes the end of ONNX Runtime. New compact ZIPs include the
    // publisher's final 128 KiB. The complete reconstructed library must still match.
    private static func onnxTail(in parent: Int32, folder: String) throws -> Data {
        let fd = openat(parent, folder + "/Wingsuit/ONNX.tail", O_RDONLY | O_NOFOLLOW_ANY | O_NONBLOCK)
        if fd < 0 && errno == ENOENT { return Data() }
        guard fd >= 0 else { throw UpdateInstaller.Problem.invalid }
        let reader = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        var info = stat()
        let size = 128 * 1024
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_size == size,
              let data = try? reader.read(upToCount: size), data.count == size
        else { throw UpdateInstaller.Problem.invalid }
        return data
    }

    private static func copy(_ source: String, to target: String, in parent: Int32,
                             mode: mode_t, digest: String, tail: Data) throws {
        let input = openat(parent, source, O_RDONLY | O_NOFOLLOW_ANY | O_NONBLOCK)
        guard input >= 0 else { throw Mismatch.localFiles }
        let reader = FileHandle(fileDescriptor: input, closeOnDealloc: true)
        var info = stat()
        guard fstat(input, &info) == 0, info.st_mode & S_IFMT == S_IFREG,
              info.st_size <= ReleaseFeed.archiveLimit,
              tail.isEmpty || info.st_size > tail.count else { throw Mismatch.localFiles }
        let output = openat(parent, target, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW_ANY, mode)
        guard output >= 0 else { throw UpdateInstaller.Problem.invalid }
        let writer = FileHandle(fileDescriptor: output, closeOnDealloc: true)
        var hash = SHA256()
        var remaining = Int(info.st_size) - tail.count
        while remaining > 0 {
            try Task.checkCancellation()
            guard let chunk = try? reader.read(upToCount: min(remaining, 1_048_576)), !chunk.isEmpty
            else { throw Mismatch.localFiles }
            hash.update(data: chunk)
            try writer.write(contentsOf: chunk)
            remaining -= chunk.count
        }
        if !tail.isEmpty {
            hash.update(data: tail)
            try writer.write(contentsOf: tail)
        }
        guard fchmod(output, mode) == 0 else { throw UpdateInstaller.Problem.invalid }
        try writer.close()
        let actual = hash.finalize().map { String(format: "%02x", $0) }.joined()
        guard actual == digest else { throw Mismatch.localFiles }
    }
}

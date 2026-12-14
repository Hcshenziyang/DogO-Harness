import Foundation

struct API {
    var pipe: HarnessPipe?

    func request(_ path: String, _ method: String = "GET", _ body: [String: Any]? = nil) async throws -> Data {
        guard let pipe else { throw Problem(error: "本地服务未连接") }
        let data = try JSONSerialization.data(withJSONObject: ["path": path, "method": method, "body": body ?? [:]])
        return try await pipe.exchange(data)
    }

    func read<T: Decodable>(_ path: String, _ method: String = "GET", _ body: [String: Any]? = nil) async throws -> T {
        try JSONDecoder().decode(T.self, from: await request(path, method, body))
    }
}

// 桌面应用与命令行共用项目目录和数据库。只管理自己启动的进程。
@MainActor
final class LocalService {
    let root: URL
    init(root: URL = Bundle.main.bundleURL.deletingLastPathComponent()) { self.root = root }

    func configuration() throws -> [String: String] {
        let file = root.appendingPathComponent(".env")
        guard FileManager.default.fileExists(atPath: file.path) else { return [:] }
        let text = try String(contentsOf: file, encoding: .utf8)
        var result = [String: String]()
        for line in text.components(separatedBy: .newlines) {
            let pair = line.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
            guard pair.count == 2 else { continue }
            let key = pair[0].trimmingCharacters(in: .whitespaces)
            guard key.hasPrefix("LLM_") || key.hasPrefix("DOGO_") else { continue }
            var value = pair[1].trimmingCharacters(in: .whitespaces)
            if value.count >= 2, let quote = value.first, quote == value.last, quote == "\"" || quote == "'" {
                value = String(value.dropFirst().dropLast())
            }
            result[key] = value
        }
        return result
    }

    func chatGPTAccount(_ action: String) async throws {
        let binary = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/dogoharness")
        let config = try configuration()
        let directory = root
        try await Task.detached {
            let process = Process()
            process.executableURL = binary
            process.currentDirectoryURL = directory
            process.arguments = [action]
            process.environment = ProcessInfo.processInfo.environment.merging(config) { _, configured in configured }
            let errors = Pipe()
            process.standardError = errors
            try process.run()
            let data = errors.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            if process.terminationStatus != 0 {
                throw Problem(error: String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines))
            }
        }.value
    }

    func connect() throws -> HarnessPipe {
        let binary = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/dogoharness")
        guard FileManager.default.isExecutableFile(atPath: binary.path) else {
            throw Problem(error: "请运行 DogO.command 重新构建本地服务")
        }
        return try HarnessPipe(binary: binary, folder: root, config: configuration())
    }
}

// 进程只通过标准输入输出收发 JSON，关闭写端后 Rust 服务会取消队列并释放 MCP。
actor HarnessPipe {
    private let process = Process()
    nonisolated var running: Bool { process.isRunning }
    private let input = Pipe(), output = Pipe()
    private var buffer = Data()

    init(binary: URL, folder: URL, config: [String: String]) throws {
        process.executableURL = binary
        process.arguments = ["--stdio"]
        process.currentDirectoryURL = folder
        process.standardInput = input
        process.standardOutput = output
        var env = ProcessInfo.processInfo.environment.merging(config) { _, new in new }
        env["PATH"] = [env["PATH"] ?? "/usr/bin:/bin", "/opt/homebrew/bin", "/usr/local/bin",
                       NSHomeDirectory() + "/.cargo/bin"].joined(separator: ":")
        let toolchain = folder.appendingPathComponent("target/toolchain")
        let bin = toolchain.appendingPathComponent("rust/bin")
        if FileManager.default.isExecutableFile(atPath: bin.appendingPathComponent("cargo").path) {
            env["PATH", default: ""] += ":" + bin.path
            env["CARGO_HOME"] = toolchain.appendingPathComponent("cargo").path
        }
        process.environment = env
        try process.run()
    }

    func exchange(_ data: Data) throws -> Data {
        guard process.isRunning else { throw Problem(error: "Rust 服务已停止，请重新连接") }
        try input.fileHandleForWriting.write(contentsOf: data + [10])
        while !buffer.contains(10) {
            let bytes = output.fileHandleForReading.availableData
            guard !bytes.isEmpty else { throw Problem(error: "Rust 服务意外退出，请重新连接") }
            buffer.append(bytes)
        }
        let end = buffer.firstIndex(of: 10)!
        let reply = Data(buffer[..<end])
        buffer.removeSubrange(...end)
        if let problem = try? JSONDecoder().decode(Problem.self, from: reply) { throw problem }
        return reply
    }

    func close() {
        try? input.fileHandleForWriting.close()
        process.waitUntilExit()
    }

    deinit { try? input.fileHandleForWriting.close() }
}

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

// 窗口独立管理项目和会话，同一数据目录共用一个后台进程。
@MainActor
final class LocalService {
    nonisolated static var dataDirectory: URL {
        if let path = ProcessInfo.processInfo.environment["DOGO_DATA_DIR"], path.hasPrefix("/") {
            return URL(fileURLWithPath: path, isDirectory: true)
        }
        return FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("DogO-Harness", isDirectory: true)
    }
    private static var shared = [URL: HarnessPipe]()
    let root: URL
    init(root: URL = LocalService.dataDirectory) { self.root = root }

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

    private var accountProcess: Process?

    func cancelAccount() {
        if let process = accountProcess, process.isRunning { process.terminate() }
    }

    func chatGPTAccount(_ action: String) async throws {
        let process = Process()
        process.executableURL = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/dogoharness")
        process.currentDirectoryURL = root
        process.arguments = [action]
        process.environment = ProcessInfo.processInfo.environment.merging(try configuration()) { _, configured in configured }
        try await runAccountProcess(process, timeout: .seconds(action == "--login-chatgpt" ? 405 : 40))
    }

    // 授权进程独立于共享的 stdio 服务。关闭面板只终止本窗口启动的授权。
    func runAccountProcess(_ process: Process, timeout: Duration) async throws {
        guard accountProcess == nil else { throw Problem(error: "正在处理订阅授权") }
        try Task.checkCancellation()
        let errors = Pipe()
        // 后代进程可能仍持有管道。非阻塞地收集有限的错误信息，不在主线程等待 EOF。
        let fd = errors.fileHandleForReading.fileDescriptor
        guard fcntl(fd, F_SETFL, O_NONBLOCK) == 0 else { throw Problem(error: "无法初始化登录管道") }
        var data = Data()
        func drainErrors() {
            var buffer = [UInt8](repeating: 0, count: 4096)
            for _ in 0..<16 {
                let n = read(fd, &buffer, buffer.count)
                if n <= 0 { break }
                data.append(contentsOf: buffer.prefix(min(n, 8192 - data.count)))
            }
        }
        process.standardError = errors
        process.standardOutput = FileHandle.nullDevice
        try process.run()
        accountProcess = process
        defer { cancelAccount(); accountProcess = nil }
        let deadline = ContinuousClock.now + timeout
        while process.isRunning {
            drainErrors()
            guard ContinuousClock.now < deadline else {
                throw Problem(error: "等待 ChatGPT 响应超时，请检查网络后重试。")
            }
            try await Task.sleep(for: .milliseconds(100))
        }
        try Task.checkCancellation()
        if process.terminationStatus != 0 {
            drainErrors()
            let message = String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
            throw Problem(error: message.isEmpty ? "授权进程意外退出，请重试。" : message)
        }
    }

    func connect() throws -> HarnessPipe {
        let binary = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/dogoharness")
        guard FileManager.default.isExecutableFile(atPath: binary.path) else {
            throw Problem(error: "请运行 DogO.command 重新构建本地服务")
        }
        if let pipe = Self.shared[root], pipe.running { return pipe }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
        let pipe = try HarnessPipe(binary: binary, folder: root, config: configuration())
        Self.shared[root] = pipe
        return pipe
    }
}

extension Notification.Name {
    static let harnessProgress = Notification.Name("DogO.progress")
}

private final class EventReader: @unchecked Sendable {
    private var buffer=Data()
    private let lock=NSLock()
    func receive(_ bytes:Data) {
        lock.lock()
        defer { lock.unlock() }
        buffer.append(bytes)
        while let end=buffer.firstIndex(of:10) {
            let line=String(decoding:buffer[..<end],as:UTF8.self)
            buffer.removeSubrange(...end)
            if line.hasPrefix("DOGO_EVENT "), let id=Int(line.dropFirst(11)) {
                DispatchQueue.main.async {
                    NotificationCenter.default.post(name:.harnessProgress,object:id)
                }
            }
        }
        if buffer.count>4096 { buffer.removeAll() }
    }
}

// 进程只通过标准输入输出收发 JSON，关闭写端后 Rust 服务会取消队列并释放 MCP。
actor HarnessPipe {
    private let process = Process()
    nonisolated var running: Bool { process.isRunning }
    private let input = Pipe(), output = Pipe()
    private var buffer = Data()
    private let events=Pipe()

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
        #if DOGO_PLUGIN_VISION
        if env["DOGO_FEATURES"] == nil && env["DOGO_FEATURE_VISION"] == nil { env["DOGO_FEATURE_VISION"] = "1" }
        #endif
        env["DOGO_PIPE_EVENTS"]="1"
        env["DOGO_DOCUMENTS_DIR"]=folder.appendingPathComponent("memory").path
        let reader=EventReader()
        events.fileHandleForReading.readabilityHandler={ handle in
            let chunk=handle.availableData
            if chunk.isEmpty { handle.readabilityHandler=nil }
            else { reader.receive(chunk) }
        }
        process.standardError=events
        process.environment = env
        try process.run()
    }

    func exchange(_ data: Data) throws -> Data {
        guard process.isRunning else { throw Problem(error: "Rust 服务已停止，请重新连接") }
        try input.fileHandleForWriting.write(contentsOf: data + [10])
        // 图片回复可能跨多个管道块，避免每次都从头扫描数 MiB。
        var scan = buffer.startIndex
        while !buffer[scan...].contains(10) {
            let bytes = output.fileHandleForReading.availableData
            guard !bytes.isEmpty else { throw Problem(error: "Rust 服务意外退出，请重新连接") }
            scan = buffer.endIndex
            buffer.append(bytes)
        }
        let end = buffer[scan...].firstIndex(of: 10)!
        let reply = Data(buffer[..<end])
        buffer.removeSubrange(...end)
        if let problem = try? JSONDecoder().decode(Problem.self, from: reply) { throw problem }
        return reply
    }

    func close() {
        try? input.fileHandleForWriting.close()
        process.waitUntilExit()
    }

    deinit { events.fileHandleForReading.readabilityHandler=nil; try? input.fileHandleForWriting.close() }
}

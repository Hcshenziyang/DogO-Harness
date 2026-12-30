import AppKit
import OSLog

struct API {
    var pipe: HarnessPipe?

    func request(_ path: String, _ method: String = "GET", _ body: [String: Any]? = nil) async throws -> Data {
        guard let pipe else { throw Problem(error: "本地服务未连接") }
        let data = try JSONSerialization.data(withJSONObject: ["path": path, "method": method, "body": body ?? [:]])
        return try await pipe.exchange(data, policy: .init(path: path, method: method, action: body?["action"] as? String))
    }

    func conversations(_ filter: String, after: String? = nil, limit: Int = 80) async throws -> Chats {
        var query = "conversations?\(filter)&limit=\(limit)"
        if let after, let cursor = after.addingPercentEncoding(withAllowedCharacters: .alphanumerics) {
            query += "&after=" + cursor
        }
        return try await read(query)
    }

    func read<T: Decodable>(_ path: String, _ method: String = "GET", _ body: [String: Any]? = nil) async throws -> T {
        try JSONDecoder().decode(T.self, from: await request(path, method, body))
    }

    func proposals(_ query: ProposalQuery) async throws -> ProposalInbox {
        try await read(query.path)
    }

    enum SyncAction {
        case pair(endpoint: String, code: String)
        case configure(enabled: Bool, projects: [String: String])
        case sync, unlink

        var parameters: [String: Any] {
            switch self {
            case .pair(let endpoint, let code): ["action": "pair", "endpoint": endpoint, "code": code]
            case .configure(let enabled, let projects): ["action": "configure", "enabled": enabled, "projects": projects]
            case .sync: ["action": "sync"]
            case .unlink: ["action": "unlink"]
            }
        }
    }

    func knowledgeSync(_ action: SyncAction? = nil) async throws -> KnowledgeSyncStatus {
        try await read("knowledge-sync", action == nil ? "GET" : "POST", action?.parameters)
    }

    func sharedKnowledge() async throws -> SharedKnowledgePage {
        try await read("knowledge-sync/items")
    }

    func markProposal(_ item: ImprovementProposal, as status: ImprovementProposal.Status) async throws {
        _ = try await request("supervisor/proposals/\(item.id)", "PUT",
                              ["source_run": item.source_run, "status": status.rawValue])
    }
}

extension SharedKnowledgePage {
    /// 只导出用户选中的明文副本。先在同目录私有写入，再原子替换保存面板确认过的目标。
    func export(_ visible: [Item], to url: URL) throws {
        let temp = url.deletingLastPathComponent().appendingPathComponent(".dogo-\(UUID().uuidString)")
        let fd = open(temp.path, O_WRONLY | O_EXCL | O_CREAT, 0o600)
        guard fd >= 0 else { throw CocoaError(.fileWriteUnknown) }
        let handle = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        do {
            try handle.write(contentsOf: Data(markdown(for: visible).utf8))
            try handle.close()
            guard rename(temp.path, url.path) == 0 else { throw CocoaError(.fileWriteUnknown) }
        } catch {
            try? FileManager.default.removeItem(at: temp)
            throw error
        }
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
    private let diagnosticLog = Logger(subsystem: "dev.dogoharness.desktop", category: "performance")
    private var buffer=Data()
    private let lock=NSLock()
    func receive(_ bytes:Data, computer: (Int, Int, Int) -> Void) {
        lock.lock()
        defer { lock.unlock() }
        buffer.append(bytes)
        while let end=buffer.firstIndex(of:10) {
            let line=String(decoding:buffer[..<end],as:UTF8.self)
            buffer.removeSubrange(...end)
            if line.hasPrefix("DOGO_COMPUTER") {
                let fields = line.split(separator: " ")
                if fields.count == 4, fields[0] == "DOGO_COMPUTER",
                   let chat = Int(fields[1]), let run = Int(fields[2]), let step = Int(fields[3]) {
                    computer(chat, run, step)
                } else if fields.count == 2, fields[0] == "DOGO_COMPUTER_END", let run = Int(fields[1]) {
                    computer(0, run, 0)
                }
            } else if line.hasPrefix("DOGO_DB ") || line.hasPrefix("DOGO_API ") || line.hasPrefix("DOGO_ENCODE ") {
                diagnosticLog.debug("\(line, privacy: .public)")
            } else if line.hasPrefix("DOGO_EVENT "), let id=Int(line.dropFirst(11)) {
                DispatchQueue.main.async {
                    NotificationCenter.default.post(name:.harnessProgress,object:id)
                }
            }
        }
        if buffer.count>4096 { buffer.removeAll() }
    }
}

/// Rust 负责桌面队列。这里再覆盖回合取消至旧驱动实际停止之间的间隙，跨所有本机管道生效。
enum DesktopOwnership {
    static func lock(_ kind: String) -> Int32? {
        let uid = geteuid()
        let fd = open("/tmp/dev.dogoharness.\(uid).\(kind).lock", O_RDWR | O_CREAT | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC, 0o600)
        guard fd >= 0 else { return nil }
        var info = stat()
        guard fstat(fd, &info) == 0, info.st_uid == uid, info.st_nlink == 1,
              (info.st_mode & S_IFMT) == S_IFREG, flock(fd, LOCK_EX | LOCK_NB) == 0 else {
            close(fd)
            return nil
        }
        return fd
    }

    static func claim() async -> Int32? {
        for _ in 0..<200 {
            if let fd = lock("driver") { return fd }
            do { try await Task.sleep(for: .milliseconds(40)) } catch { break }
        }
        return nil
    }
}

// 进程只通过标准输入输出收发 JSON，关闭写端后 Rust 服务会取消队列并释放 MCP。
actor HarnessPipe {
    nonisolated let policyURL: URL
    private let process = Process()
    nonisolated var running: Bool { process.isRunning && transport.connected }
    private let input = Pipe(), output = Pipe()
    private let transport: PipeTransport
    private var requestID: UInt64 = 0
    private let events=Pipe()
    #if DOGO_CUA
    private var computers = [Int: CuaSession]()
    #else
    private var computers = [Int: ComputerSession]()
    #endif

    init(binary: URL, folder: URL, config: [String: String]) throws {
        process.executableURL = binary
        process.arguments = ["--stdio"]
        process.currentDirectoryURL = folder
        process.standardInput = input
        process.standardOutput = output
        var env = ProcessInfo.processInfo.environment.merging(config) { _, new in new }
        let database = env["DOGO_DB_PATH"].flatMap { $0.isEmpty ? nil : $0 } ?? "dogoharness.sqlite3"
        let directory = URL(fileURLWithPath: folder.path, isDirectory: true)
        policyURL = URL(fileURLWithPath: database, relativeTo: directory).absoluteURL.resolvingSymlinksInPath()
            .deletingLastPathComponent().appendingPathComponent("supervisor/POLICY.md")
        env["PATH"] = [env["PATH"] ?? "/usr/bin:/bin", "/opt/homebrew/bin", "/usr/local/bin",
                       NSHomeDirectory() + "/.cargo/bin"].joined(separator: ":")
        let toolchain = folder.appendingPathComponent("target/toolchain")
        let bin = toolchain.appendingPathComponent("rust/bin")
        if FileManager.default.isExecutableFile(atPath: bin.appendingPathComponent("cargo").path) {
            env["PATH", default: ""] += ":" + bin.path
            env["CARGO_HOME"] = toolchain.appendingPathComponent("cargo").path
        }
        #if DOGO_CUA
        env["DOGO_DESKTOP_CUA"] = "1"
        #else
        env.removeValue(forKey: "DOGO_DESKTOP_CUA")
        #endif
        #if DOGO_BRANCHES
        env["DOGO_DESKTOP_BRANCHES"] = "1"
        #else
        env.removeValue(forKey: "DOGO_DESKTOP_BRANCHES")
        #endif
        env["DOGO_PIPE_EVENTS"]="1"
        env["DOGO_DOCUMENTS_DIR"]=folder.appendingPathComponent("memory").path
        let reader=EventReader()
        process.standardError=events
        process.environment = env
        transport = try PipeTransport(input: input.fileHandleForWriting, output: output.fileHandleForReading)
        do { try process.run() } catch { transport.close(); throw error }
        events.fileHandleForReading.readabilityHandler={ [weak self] handle in
            let chunk=handle.availableData
            if chunk.isEmpty {
                handle.readabilityHandler=nil
                Task { await self?.stopComputers() }
            }
            else {
                reader.receive(chunk) { chat, run, step in
                    Task { await self?.computer(chat: chat, run: run, step: step) }
                }
            }
        }
    }

    /// 同一桌面进程只消费一次工具请求，用户切换会话或关闭会话窗口不影响运行。
    private func computer(chat: Int, run: Int, step: Int) async {
        guard step > 0 else {
            #if DOGO_CUA
            await computers.removeValue(forKey: run)?.stop()
            #else
            computers[run] = nil
            #endif
            return
        }
        let api = API(pipe: self)
        let path = "conversations/\(chat)/turns/\(run)/window"
        do {
            let lock = await DesktopOwnership.claim()
            defer { if let lock { Darwin.close(lock) } }
            let payload = try await api.request(path, "POST", ["step": step, "action": "claim"])
            guard lock != nil, let human = DesktopOwnership.lock("human") else {
                _ = try await api.request(path, "POST", ["step":step, "action":"failed", "text":"桌面已被接管或上一操作尚未退出，请重新定位"])
                return
            }
            Darwin.close(human)
            #if DOGO_CUA
            let session = computers[run] ?? CuaSession()
            computers[run] = session
            let result = await session.perform(payload, run: run) { [weak self] action in
                Task {
                    guard let self else { return }
                    let api = API(pipe: self)
                    do {
                        if action == "stop" {
                            _ = try await api.request("conversations/\(chat)/turns/\(run)", "DELETE")
                        } else {
                            _ = try await api.request("conversations/\(chat)/runs/\(run)/pause", "POST")
                        }
                    } catch {
                        // 暂停失败时保留本地停止状态，避免继续操作。
                        await MainActor.run { NSSound.beep() }
                    }
                }
            }
            var body: [String: Any] = ["step":step, "action":result.action, "text":result.text]
            if let frame = result.frame { body["frame"] = frame }
            _ = try await api.request(path, "POST", body)
            #else
            let session = computers[run] ?? ComputerSession()
            computers[run] = session
            let result: (String, String)
            do {
                let request = try JSONDecoder().decode(ComputerRequest.self, from: payload)
                result = ("done", try await session.execute(request))
            } catch is DecodingError {
                result = ("failed", "窗口工具参数格式错误，请按工具定义调用")
            } catch WindowOperations.Failure.uncertain {
                result = ("unknown", "")
            } catch {
                result = ("failed", error.localizedDescription)
            }
            _ = try await api.request(path, "POST", ["step": step, "action": result.0, "text": result.1])
            #endif
        } catch {
            // 过期或已取消的请求不能重发，避免重复副作用。
            return
        }
    }

    func exchange(_ data: Data, policy: PipeTransport.Policy) async throws -> Data {
        guard running else { throw Problem(error: "Rust 服务已停止，请重新连接") }
        requestID += 1
        return try await transport.exchange(data, id: requestID, policy: policy)
    }

    // 聊天区的暂停与停止也要中断已领取的批量操作，不能等整批返回后再关闭。
    func stopComputer(_ run: Int) async {
        #if DOGO_CUA
        await computers[run]?.stop()
        #endif
    }

    private func stopComputers() async {
        #if DOGO_CUA
        let sessions = Array(computers.values)
        computers.removeAll()
        for session in sessions { await session.stop() }
        #endif
    }

    func close() async {
        await stopComputers()
        transport.close()
        let process = self.process
        await withCheckedContinuation { done in
            DispatchQueue.global().async {
                process.waitUntilExit()
                done.resume()
            }
        }
    }

    deinit { events.fileHandleForReading.readabilityHandler=nil; transport.close() }
}

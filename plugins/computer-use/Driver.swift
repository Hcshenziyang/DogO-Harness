import Foundation

/// 一个运行中的每位助手独立持有驱动和 MCP 连接。阻塞管道只在 io 上读写。
final class CuaDriver: @unchecked Sendable {
    struct Reply: Sendable {
        let action: String
        let text: String
        var frame: String?
        var binding: String?
        var disconnected = false
    }
    private typealias Object = [String: Any]
    private let io = DispatchQueue(label: "dev.dogo.cua.io", qos: .userInitiated)
    private let lock = NSLock()
    private let cleanup = DispatchGroup()
    private var stopped = false
    private var supervisor: Process?
    private var proxy: Process?
    private let lifetime = Pipe()
    private let id = UUID()
    private let binary: URL
    private let label: String
    private var folder: URL { URL(fileURLWithPath: "/private/tmp/dogo-" + id.uuidString) }
    private let input = Pipe(), output = Pipe()
    private var buffer = Data()
    private var sequence = 0
    private var tools = [String: Object]()

    init(binary: URL, label: String) {
        self.binary = binary
        self.label = label
    }

    /// 先阻止新的启动，再中断等待中的读取，最后在管道退出后删除私有 socket。
    func stop() {
        let children = lock.withLock { () -> (Process?, Process?)? in
            guard !stopped else { return nil }
            stopped = true
            cleanup.enter()
            return (supervisor, proxy)
        }
        guard let (guardProcess, bridge) = children else { return }
        try? lifetime.fileHandleForWriting.close()
        if let bridge, bridge.isRunning { bridge.terminate() }
        DispatchQueue.global(qos: .utility).async { [cleanup] in
            defer { cleanup.leave() }
            if let bridge {
                for _ in 0..<30 where bridge.isRunning { Thread.sleep(forTimeInterval: 0.02) }
                if bridge.isRunning { kill(bridge.processIdentifier, SIGKILL) }
                bridge.waitUntilExit()
            }
            guardProcess?.waitUntilExit()
        }
    }

    func execute(_ payload: Data) async -> Reply {
        await withCheckedContinuation { continuation in
            io.async { [self] in
                let timer = DispatchWorkItem { [weak self] in self?.stop() }
                DispatchQueue.global().asyncAfter(deadline: .now() + 80, execute: timer)
                defer { timer.cancel() }
                var issued = false
                do {
                    let reply = try self.handle(payload, issued: &issued)
                    continuation.resume(returning: reply)
                } catch {
                    self.stop()
                    // 已领取的调用失去连接时，必须等守护进程确认子进程退出后才能交还桌面。
                    self.cleanup.wait()
                    let reason = (error as? Problem)?.error ?? "驱动连接中断，请检查 DogO 的系统权限"
                    continuation.resume(returning: Reply(action: issued ? "unknown" : "failed", text: reason, disconnected: true))
                }
            }
        }
    }

    private func spawn(_ args: [String], proxy: Bool) throws -> Process {
        let p = Process()
        p.executableURL = proxy ? binary : binary.deletingLastPathComponent().appendingPathComponent("cua-guard")
        p.arguments = args
        if proxy { p.currentDirectoryURL = folder }
        var env = ProcessInfo.processInfo.environment.filter { !$0.key.hasPrefix("LLM_") && !$0.key.hasPrefix("DOGO_") }
        env["CUA_DRIVER_RS_TELEMETRY_ENABLED"] = "0"
        env["CUA_DRIVER_RS_UPDATE_CHECK"] = "0"
        env["DO_NOT_TRACK"] = "1"
        p.environment = env
        p.standardError = FileHandle.nullDevice
        if proxy {
            p.standardInput = input
            p.standardOutput = output
        } else {
            p.standardInput = lifetime
            p.standardOutput = FileHandle.nullDevice
        }
        try lock.withLock {
            guard !stopped else { throw CancellationError() }
            try p.run()
            if proxy { self.proxy = p } else { supervisor = p }
        }
        return p
    }

    private func connect() throws {
        let socket = folder.appendingPathComponent("driver.sock").path
        let service = try spawn([id.uuidString], proxy: false)
        for _ in 0..<160 {
            if FileManager.default.fileExists(atPath: socket) || !service.isRunning { break }
            Thread.sleep(forTimeInterval: 0.05)
        }
        guard service.isRunning, FileManager.default.fileExists(atPath: socket) else {
            throw Problem(error: "内嵌 Cua Driver 启动失败，请检查应用签名和系统权限")
        }
        _ = try spawn(["mcp", "--embedded", "--socket", socket], proxy: true)
        _ = try rpc("initialize", ["protocolVersion":"2025-06-18", "capabilities":Object(),
                                   "clientInfo":["name":"DogO", "version":"1"]])
        try send(["jsonrpc":"2.0", "method":"notifications/initialized"])
        var cursor: String?
        repeat {
            let page = try rpc("tools/list", cursor.map { ["cursor":$0] } ?? [:])
            for tool in page["tools"] as? [Object] ?? [] {
                if let name = tool["name"] as? String { tools[name] = tool }
            }
            cursor = page["nextCursor"] as? String
        } while cursor != nil
        guard !tools.isEmpty else { throw Problem(error: "驱动未返回可用工具") }
    }

    private func send(_ object: Object) throws {
        var line = try JSONSerialization.data(withJSONObject: object)
        line.append(10)
        try input.fileHandleForWriting.write(contentsOf: line)
    }

    private func rpc(_ method: String, _ params: Object) throws -> Object {
        sequence += 1
        try send(["jsonrpc":"2.0","id":sequence,"method":method,"params":params])
        while true {
            guard !lock.withLock({ stopped }) else { throw CancellationError() }
            if let end = buffer.firstIndex(of: 10) {
                let line = buffer[..<end]
                buffer.removeSubrange(...end)
                guard let msg = try JSONSerialization.jsonObject(with: line) as? Object,
                      (msg["id"] as? Int) == sequence else { continue }
                if let result = msg["result"] as? Object { return result }
                let error = msg["error"] as? Object
                throw Problem(error: error?["message"] as? String ?? "MCP 响应无效")
            }
            let chunk = output.fileHandleForReading.availableData
            guard !chunk.isEmpty, buffer.count + chunk.count < 32 * 1024 * 1024 else {
                throw Problem(error: "驱动断开或响应过大")
            }
            buffer.append(chunk)
        }
    }

    private func handle(_ data: Data, issued: inout Bool) throws -> Reply {
        guard let request = try JSONSerialization.jsonObject(with: data) as? Object,
              let args = request["arguments"] as? Object else { throw Problem(error: "缺少工具参数") }
        if tools.isEmpty { try connect() }
        let name = args["name"] as? String ?? ""
        if request["name"] as? String == "computer_tools" {
            if name.isEmpty {
                let rows = tools.keys.sorted().map { key -> String in
                    let schema = tools[key]?["inputSchema"] as? Object
                    let fields = (schema?["properties"] as? Object)?.keys.sorted().filter { $0 != "session" } ?? []
                    return key + "(" + fields.joined(separator: ", ") + ")"
                }
                return Reply(action: "done", text: rows.joined(separator: "\n"))
            }
            guard let tool = tools[name] else { return Reply(action: "failed", text: "工具不存在，请查询 computer_tools") }
            let json = try JSONSerialization.data(withJSONObject: tool, options: [.sortedKeys])
            return Reply(action: "done", text: String(decoding: json, as: UTF8.self))
        }
        guard request["name"] as? String == "computer_call", let tool = tools[name],
              var values = args["arguments"] as? Object else {
            return Reply(action: "failed", text: "工具名或参数无效，请通过 computer_tools 查询")
        }
        let schema = tool["inputSchema"] as? Object
        if (schema?["properties"] as? Object)?["session"] != nil { values["session"] = label }
        issued = true
        let result = try rpc("tools/call", ["name":name,"arguments":values])
        var text = [String]()
        var frame: String?
        for part in result["content"] as? [Object] ?? [] {
            if let value = part["text"] as? String { text.append(value) }
            if part["type"] as? String == "image", let image = part["data"] as? String,
               let mime = part["mimeType"] as? String, ["image/jpeg","image/png"].contains(mime) {
                if image.utf8.count < 8 * 1024 * 1024 - 32 {
                    frame = "data:\(mime);base64,\(image)"
                } else { text.append("截图过大，请降低 max_image_dimension 后重新读取。") }
            }
        }
        var binding: String?
        if let detail = result["structuredContent"] as? Object {
            if name == "get_window_state" {
                binding = detail["snapshot_id"] as? String
            } else if name == "get_browser_state" {
                binding = detail["target_id"] as? String
            }
            let json = try JSONSerialization.data(withJSONObject: detail, options: [.sortedKeys])
            // 控件令牌和浏览器目标引用可能只出现在结构化结果中。
            if text.isEmpty || json.count < 64000 {
                text.append(String(decoding: json, as: UTF8.self))
            } else if let elements = detail["elements"] as? [Object] {
                // 大窗口仅保留可定位的节点字段，避免两份完整树挤掉令牌。
                let rows = elements.compactMap { row -> String? in
                    guard let token = row["element_token"] as? String else { return nil }
                    return [token, row["role"] as? String, row["label"] as? String]
                        .compactMap { $0 }.joined(separator: " ")
                }
                text.insert(rows.joined(separator: "\n"), at: 0)
            } else {
                text.insert(String(decoding: json, as: UTF8.self), at: 0)
            }
        }
        var body = text.joined(separator: "\n")
        if body.isEmpty { body = frame == nil ? "驱动未返回文本，请核对结果" : "已获取截图" }
        if body.utf8.count > 120 * 1024 {
            body = String(decoding: body.utf8.prefix(120 * 1024), as: UTF8.self) + "\n（已截断，请缩小查询范围）"
        }
        return Reply(action: result["isError"] as? Bool == true ? "error" : "done", text: body, frame: frame, binding: binding)
    }
}

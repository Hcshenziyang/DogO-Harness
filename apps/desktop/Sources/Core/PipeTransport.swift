import Foundation
import Darwin

/// 一个服务进程一个传输对象。文件描述符、缓冲和 continuation 只在 io 队列上修改。
/// 非阻塞读写保证管道写满时仍能收响应、处理取消和超时。
final class PipeTransport: @unchecked Sendable {
    struct Policy: Sendable {
        let control: Bool
        let maintenance: Bool
        let background: Bool
        let timeout: TimeInterval

        init(path: String, method: String, action: String? = nil, timeout: TimeInterval? = nil) {
            let route = path.prefix { $0 != "?" }
            control = (route == "grok" && method == "POST" && (action == "cancel" || action == "logout")) ||
                (method == "DELETE" && route.contains("/turns/")) ||
                (method == "POST" && (route.contains("/commands/") ||
                    ["/pause", "/permission", "/steer", "/discuss", "/window"].contains { route.hasSuffix($0) }))
            maintenance = route == "local-data/backup" || route == "local-data/restore"
            background = method == "POST" && (route.hasSuffix("/branch-summary") || route.hasSuffix("/compare"))
            let slow = background || route.contains("/mcp/") || (method == "POST" &&
                (route.hasSuffix("/messages") || ["knowledge-sync", "grok", "providers/models", "model-sources/local", "model-sources/cli"].contains(String(route))))
            self.timeout = timeout ?? (maintenance ? 1800 : control ? 17 : slow ? 605 : 32)
        }
    }

    private struct Pending {
        let continuation: CheckedContinuation<Data, Error>
        let timer: DispatchSourceTimer
        let maintenance: Bool
    }

    private struct Write {
        let id: UInt64?
        let data: Data
        var offset = 0
    }

    private let io = DispatchQueue(label: "dev.dogoharness.pipe")
    private let reader: DispatchSourceRead
    private let writer: DispatchSourceWrite
    private var writing = false
    private var closed = false
    private var pending = [UInt64: Pending]()
    private var outgoing = [Write]()
    private var incoming = Data()
    private static let maxRequest = 17 * 1024 * 1024
    private static let maxResponse = 24 * 1024 * 1024 + 128
    private static let prefix = Data(#"{"request_id":"#.utf8)
    private static let response = Data(#","response":"#.utf8)
    private static let problem = Data(#"{"error":"#.utf8)
    var connected: Bool { io.sync { !closed } }

    init(input: FileHandle, output: FileHandle) throws {
        let readFD = output.fileDescriptor, writeFD = input.fileDescriptor
        guard fcntl(readFD, F_SETFL, O_NONBLOCK) == 0,
              fcntl(writeFD, F_SETFL, O_NONBLOCK) == 0,
              fcntl(writeFD, F_SETNOSIGPIPE, 1) == 0 else {
            throw Problem(error: "无法初始化本地服务管道")
        }
        reader = DispatchSource.makeReadSource(fileDescriptor: readFD, queue: io)
        writer = DispatchSource.makeWriteSource(fileDescriptor: writeFD, queue: io)
        reader.setCancelHandler { try? output.close() }
        writer.setCancelHandler { try? input.close() }
        reader.setEventHandler { [weak self] in self?.readAvailable() }
        writer.setEventHandler { [weak self] in self?.writeAvailable() }
        reader.resume()
    }

    func exchange(_ data: Data, id: UInt64, policy: Policy) async throws -> Data {
        try Task.checkCancellation()
        // API 已编码正文。只追加信封字段，图片和大正文不会再次经过 JSON 对象树。
        guard data.last == 125 else { throw Problem(error: "请求格式错误") }
        var frame = Data(data.dropLast())
        frame.append(contentsOf: ",\"request_id\":\(id),\"background\":\(policy.background)}\n".utf8)
        guard frame.count <= Self.maxRequest else { throw Problem(error: "请求过大，请减少附件或正文") }
        let bytes = frame
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                io.async { [self] in
                    guard !self.closed else {
                        continuation.resume(throwing: Problem(error: "本地服务已断开，请重新连接"))
                        return
                    }
                    let queued = self.outgoing.reduce(0) { $0 + $1.data.count }
                    guard self.pending.count < (policy.control ? 40 : 32),
                          queued + bytes.count <= (policy.control ? 64 : 48) * 1024 * 1024 else {
                        continuation.resume(throwing: Problem(error: "本地请求过多，尚未执行，请稍后重试"))
                        return
                    }
                    let timer = DispatchSource.makeTimerSource(queue: self.io)
                    timer.schedule(deadline: .now() + policy.timeout)
                    timer.setEventHandler { [weak self] in self?.cancel(id, timedOut: true) }
                    self.pending[id] = Pending(continuation: continuation, timer: timer, maintenance: policy.maintenance)
                    timer.resume()
                    self.enqueue(Write(id: id, data: bytes))
                }
                // 取消可能先于 continuation 注册到达。两个方向都检查，由队列保证只恢复一次。
                if Task.isCancelled { io.async { self.cancel(id) } }
            }
        } onCancel: {
            self.io.async { self.cancel(id) }
        }
    }

    private func cancel(_ id: UInt64, timedOut: Bool = false) {
        guard let item = pending[id], timedOut || !item.maintenance else { return }
        pending[id] = nil
        item.timer.cancel()
        if timedOut {
            item.continuation.resume(throwing: Problem(error: Problem.localTimeout))
        } else {
            item.continuation.resume(throwing: CancellationError())
        }
        if let i = outgoing.firstIndex(where: { $0.id == id }), outgoing[i].offset == 0 {
            outgoing.remove(at: i)
        } else if !item.maintenance {
            // 部分写入的行必须写完，取消帧只终止等待和可撤销的工作，绝不重放操作。
            enqueue(Write(id: nil, data: Data("{\"cancel\":\(id)}\n".utf8)))
        }
    }

    private func enqueue(_ item: Write) {
        outgoing.append(item)
        if !writing { writing = true; writer.resume() }
    }

    private func writeAvailable() {
        guard !closed else { return }
        for _ in 0..<16 {
            guard let first = outgoing.first else {
                if writing { writing = false; writer.suspend() }
                return
            }
            let n = first.data.withUnsafeBytes { bytes in
                Darwin.write(Int32(writer.handle), bytes.baseAddress!.advanced(by: first.offset),
                             min(bytes.count - first.offset, 65536))
            }
            if n < 0 && (errno == EAGAIN || errno == EINTR) { return }
            guard n > 0 else { fail("本地服务写入失败，请重新连接"); return }
            outgoing[0].offset += n
            if outgoing[0].offset == first.data.count { outgoing.removeFirst() }
        }
    }

    private func readAvailable() {
        guard !closed else { return }
        var buffer = [UInt8](repeating: 0, count: 65536)
        for _ in 0..<16 {
            let n = Darwin.read(Int32(reader.handle), &buffer, buffer.count)
            if n < 0 && (errno == EAGAIN || errno == EINTR) { return }
            guard n > 0 else { fail("本地服务已断开，请重新连接"); return }
            var start = 0
            // 仅扫描本次收到的字节，保留跨块的未完成行。
            while let end = buffer[start..<n].firstIndex(of: 10) {
                incoming.append(contentsOf: buffer[start..<end])
                guard incoming.count <= Self.maxResponse, receive(incoming) else {
                    fail("本地服务返回无效数据，请重新连接")
                    return
                }
                incoming = Data()
                start = end + 1
            }
            incoming.append(contentsOf: buffer[start..<n])
            guard incoming.count <= Self.maxResponse else { fail("本地服务响应过大"); return }
        }
    }

    /// 服务端固定写出紧凑前缀。只取编号和正文切片，业务解码在等待该编号的任务内进行。
    private func receive(_ frame: Data) -> Bool {
        guard frame.starts(with: Self.prefix), frame.last == 125 else { return false }
        let fields = frame.dropFirst(Self.prefix.count)
        guard let comma = fields.prefix(21).firstIndex(of: 44),
              let id = UInt64(String(decoding: fields[..<comma], as: UTF8.self)) else { return false }
        guard fields[comma...].starts(with: Self.response) else {
            return fields[comma...] == Data(",\"task_id\":\(id)}".utf8)
        }
        let reply = fields[comma...].dropFirst(Self.response.count).dropLast()
        guard !reply.isEmpty else { return false }
        guard let item = pending.removeValue(forKey: id) else { return true } // 取消或超时后的迟到响应
        item.timer.cancel()
        if reply.starts(with: Self.problem), let problem = try? JSONDecoder().decode(Problem.self, from: reply) {
            item.continuation.resume(throwing: problem)
        } else {
            item.continuation.resume(returning: Data(reply))
        }
        return true
    }

    private func fail(_ message: String) {
        guard !closed else { return }
        closed = true
        reader.cancel()
        if !writing { writer.resume() }
        writer.cancel()
        for item in pending.values {
            item.timer.cancel()
            item.continuation.resume(throwing: Problem(error: message))
        }
        pending.removeAll()
        outgoing.removeAll()
        incoming = Data()
    }

    func close() {
        io.async { self.fail("本地服务已关闭") }
    }
}

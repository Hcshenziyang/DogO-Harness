import Foundation

struct CompanionLine: Codable, Identifiable, Equatable {
    enum Kind: String, Codable { case user, answer, thought, invitation, receipt }
    var id = UUID()
    var time = Date()
    let kind: Kind
    var text: String
    var note: String?
    var chatID: Int?
    var shareLabel: String?
    var isMine: Bool { kind == .user }
}

struct CompanionNote: Codable, Identifiable, Equatable {
    var id = UUID()
    var text: String
    var time = Date()
}

enum CompanionVoice: Int, CaseIterable, Codable {
    case sunny = 3, mellow = 19, calm = 29, bright = 26, apple = -1
    var title: String {
        switch self {
        case .sunny: "晴柚"
        case .mellow: "蜜茶"
        case .calm: "晚风"
        case .bright: "汽水"
        case .apple: "系统女声"
        }
    }
}

enum CompanionFrequency: String, Codable, CaseIterable {
    case normal = "适时提醒", rare = "只看任务", muted = "安静陪伴"
}

/// 主会话的公开摘录只参与当次询问。磁盘不保存原文、语音、工具返回、输入框草稿或完整事件流。
struct CompanionBook: Codable {
    var lines = [CompanionLine]()
    var notes = [CompanionNote]()
    var model = ""
    var readAloud = false
    var voice: CompanionVoice = .sunny
    var speed = 1.08
    var frequency: CompanionFrequency = .normal
    var snoozeUntil: Date?
    var contextStart = Date.distantPast
    var lastInitiative: Date?
    var collapsed = false
    var dockTop = false

    static let lineLimit = 120
    static let noteLimit = 48
    static let noteLength = 240
    var quiet: Bool { frequency == .muted || (snoozeUntil ?? .distantPast) > Date() }

    mutating func append(_ line: CompanionLine) {
        lines.append(line)
        if lines.count > Self.lineLimit { lines.removeFirst(lines.count - Self.lineLimit) }
    }

    /// 紧邻用户确认的内容才可加入长期记忆，模型给的建议只在界面上等待点击。
    mutating func remember(_ input: String, replacing: UUID? = nil) throws {
        let value = Self.normalized(input)
        guard (1...Self.noteLength).contains(value.count) else {
            throw Problem(error: "一条记忆可以写 1 至 \(Self.noteLength) 个字。")
        }
        guard !Self.looksPrivate(value) else {
            throw Problem(error: "这段文字像是账号凭据，换成不含隐私的描述再记吧。")
        }
        guard !notes.contains(where: { $0.text == value && $0.id != replacing }) else { return }
        if let id = replacing, let i = notes.firstIndex(where: { $0.id == id }) {
            notes[i].text = value
            notes[i].time = Date()
            contextStart = Date()
        } else {
            guard notes.count < Self.noteLimit else { throw Problem(error: "记忆本写满了，先整理一下已有内容吧。") }
            notes.append(CompanionNote(text: value))
        }
        for i in lines.indices where lines[i].note == value { lines[i].note = nil }
    }

    mutating func forget(_ id: UUID) {
        notes.removeAll { $0.id == id }
        // 已删除的偏好可能仍出现在旧聊天里。保留可阅读的记录，后续请求只带删除后的对话。
        contextStart = Date()
        for i in lines.indices { lines[i].note = nil }
    }

    static func normalized(_ text: String) -> String {
        text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    static func looksPrivate(_ value: String) -> Bool {
        let lower = value.lowercased()
        return ["密码", "口令", "私钥", "验证码", "access_token", "api key", "api_key", "bearer ",
                "password", "secret=", "sk-", "-----begin "].contains { lower.contains($0) }
    }

    static func explicitNote(_ raw: String) -> String? {
        let text = normalized(raw)
        guard let head = ["请帮我记住", "帮我记住", "请记住", "帮我记一下", "记住", "记一下"].first(where: text.hasPrefix)
        else { return nil }
        let body = String(text.dropFirst(head.count)).trimmingCharacters(in: CharacterSet(charactersIn: " ：:，,。"))
        guard !body.isEmpty, !["了", "吗", "什么", "什么了"].contains(body),
              !body.hasSuffix("?"), !body.hasSuffix("？") else { return nil }
        return body
    }

    static func suggestedNote(_ raw: String) -> String? {
        let text = normalized(raw)
        guard (4...100).contains(text.count), !looksPrivate(text),
              ["我习惯", "我偏好", "我喜欢", "我不喜欢", "以后叫我", "我希望你", "下次请", "以后请", "我叫"]
                .contains(where: text.hasPrefix),
              !text.contains("？"), !text.contains("?") else { return nil }
        return text
    }

    /// 相关记忆优先，剩下的位置给最近确认的偏好。限制每次输入的长度。
    func relevant(to query: String) -> [String] {
        func terms(_ value: String) -> Set<String> {
            let chars = Array(value.lowercased().filter { $0.isLetter || $0.isNumber })
            return Set(zip(chars, chars.dropFirst()).map { String([$0.0, $0.1]) })
        }
        let keys = terms(query)
        var ranked: [(CompanionNote, Int)] = notes.map { ($0, terms($0.text).intersection(keys).count) }
        ranked.sort { left, right in
            if left.1 != right.1 { return left.1 > right.1 }
            return left.0.time > right.0.time
        }
        var total = 0
        return ranked.prefix(10).compactMap { pair in
            guard total + pair.0.text.count <= 1200 else { return nil }
            total += pair.0.text.count
            return pair.0.text
        }
    }

    var context: [[String: String]] {
        var recent = lines.filter { $0.time >= contextStart && $0.kind != .receipt && $0.shareLabel == nil }
            .suffix(12)
        while let first = recent.first, !first.isMine { recent = recent.dropFirst() }
        return recent.map { ["role": $0.isMine ? "user" : "assistant", "content": String($0.text.prefix(700))] }
    }

    static func load(at root: URL) throws -> Self {
        let path = root.appendingPathComponent("companion.json")
        guard FileManager.default.fileExists(atPath: path.path) else { return Self() }
        return try JSONDecoder().decode(Self.self, from: Data(contentsOf: path))
    }

    func save(at root: URL) throws {
        let folder = root
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let path = folder.appendingPathComponent("companion.json")
        try JSONEncoder().encode(self).write(to: path, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: path.path)
    }
}

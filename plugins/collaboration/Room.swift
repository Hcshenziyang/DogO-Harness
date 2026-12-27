import Foundation

enum RoomArea: String, CaseIterable {
    case text = "常规对话", research = "项目研讨", execution = "项目协作"
}

/// 讨论属于当前会话。答复和共创稿作为附属记录保存，不自动追加到普通消息。
enum RoomMode: String, CaseIterable, Codable {
    case discuss, compare, relay
    var title: String {
        switch self {
        case .discuss: "圆桌讨论"
        case .compare: "独立对照"
        case .relay: "接力审稿"
        }
    }
    var symbol: String {
        switch self {
        case .discuss: "bubble.left.and.bubble.right"
        case .compare: "rectangle.split.2x1"
        case .relay: "pencil.and.outline"
        }
    }
    var detail: String {
        switch self {
        case .discuss: "各自提出建议，再由你决定是否请主持人综合。"
        case .compare: "同题独立回答。先隐藏作者，看完再揭晓。"
        case .relay: "第一位起草，后面的成员依次审阅上一稿。"
        }
    }
    func role(_ index: Int) -> String {
        switch self {
        case .discuss: ["主持与建议", "质疑与反例", "落地方案", "独立复核"][index]
        case .compare: "独立作答"
        case .relay: index == 0 ? "起草" : "第 \(index) 次审稿"
        }
    }
}

struct RoomSeat: Codable, Identifiable {
    var id = UUID()
    var agentID: Int
    var name: String
    var model: String
    var modelName: String
    var perspective = ""
    func role(_ mode: RoomMode, _ index: Int) -> String {
        let text = perspective.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty || mode == .compare ? mode.role(index) : text
    }
}

enum RoomStep: String, Codable { case opening, exchange, followUp, synthesis }

/// 服务端依据公开回复生成的下一步。客户端只消费本次保存回执，不从历史正文推断指令。
struct RoomContinuation: Decodable {
    static let limit = 3
    let step: RoomStep
    let wave: Int
    let seats: [Int]
    let reason: String?

    static func budget(_ members: Int) -> String {
        "每次全体提问最多接话 \(limit) 轮，含首轮和综合最多 \(members * (limit + 1) + 1) 个发言任务"
    }
    static func heading(_ wave: Int) -> String {
        "第 \(wave) 轮 · 点名回应"
    }
    static func status(wave: Int, done: Int, total: Int, responder: String?) -> String {
        if let responder {
            return "第 \(wave) 轮 · \(responder.prefix(12)) 回应"
        }
        return heading(wave) + " · " + (done == total ? "\(total) 份发言" : "已完成 \(done) / \(total)")
    }
}
enum RoomState: String, Codable {
    case waiting, running, done, failed, stopped, blocked
    var label: String {
        switch self {
        case .waiting: "等待中"
        case .running: "作答中"
        case .done: "已完成"
        case .failed: "未完成"
        case .stopped: "已停止"
        case .blocked: "等待上一稿"
        }
    }
    var busy: Bool { self == .waiting || self == .running }
}

struct RoomAnswer: Identifiable, Codable {
    var id = UUID()
    let seat: Int
    var state: RoomState = .waiting
    var text = ""
    var failure: String?
    var previous: [String] = []
    var tokens: Int?
    var estimated: Bool?
    var addressedTo: Int?
    var passed: Bool?
    mutating func prepareRetry() {
        if state == .failed || state == .stopped {
            previous.append([failure ?? state.label, text].filter { !$0.isEmpty }.joined(separator: "\n"))
        }
        state = .waiting
        text = ""
        failure = nil
        addressedTo = nil
        passed = nil
    }
}

struct RoomRound: Identifiable, Codable {
    var id = UUID()
    let step: RoomStep
    let question: String
    var answers: [RoomAnswer]
    var reason: String?

    var complete: Bool { answers.allSatisfy { $0.state == .done } }
    var canFold: Bool { (answers.count > 1 || step == .exchange) && complete }
}

/// 阅读操作不改变追问对象或保存版本。只有已经收齐、已有综合的发言才默认收起。
struct RoomReading<ID: Hashable> {
    var expanded = [ID: Bool]()
    var foldedAnswers = Set<ID>()
    var destination: ID?
    var highlight: ID?
    var comparison = 0

    func isOpen(_ group: ID, canFold: Bool, summarized: Bool) -> Bool {
        !canFold || (expanded[group] ?? !summarized)
    }

    mutating func reveal(_ answer: ID, group: ID) {
        expanded[group] = true
        foldedAnswers.remove(answer)
        highlight = answer
        destination = answer
    }
}

/// 只在发送追问时拼接用户看过的引用，不改变原答复、综合材料或默认模型。
struct RoomReply {
    var text = ""
    var target: Int?
    var quote = ""
    var focus = false

    var question: String {
        let prompt = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let excerpt = quote.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !excerpt.isEmpty else { return prompt }
        return "> " + excerpt.replacingOccurrences(of: "\n", with: "\n> ") + "\n\n" + prompt
    }
    var valid: Bool {
        !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && question.unicodeScalars.count <= 8000
    }
    mutating func address(_ seat: Int) {
        target = seat
        focus = true
    }
    mutating func cite(_ excerpt: String) {
        quote = excerpt
        focus = true
    }
    mutating func sent() {
        text = ""
        quote = ""
    }
}

struct RoomRecord: Identifiable, Codable {
    var id = UUID()
    let conversationID: Int
    let context: [RoomExcerpt]
    let mode: RoomMode
    let freeDiscussion: Bool?
    let members: [RoomSeat]
    var rounds: [RoomRound]
    var draft = ""
    var versions: [String] = []
    var anonymous: Bool
    var order: [Int]
    var title: String { String(question.split(whereSeparator: \.isWhitespace).joined(separator: " ").prefix(60)) }
    var question: String { rounds.first?.question ?? "" }
    var succeeded: Bool { rounds.contains { $0.answers.contains { $0.state == .done } } }
    var lastSummary: Int? { rounds.lastIndex { $0.step == .synthesis && $0.complete } }
    func positions(_ index: Int) -> [Int] {
        index == 0 && mode == .compare ? order : Array(rounds[index].answers.indices)
    }
    // 按展示顺序查找，不通过错误跳转泄露盲评排序。
    var interrupted: [(Int, RoomAnswer)] {
        rounds.indices.flatMap { r in
            positions(r).compactMap { i in
                let a = rounds[r].answers[i]
                return a.state == .failed || a.state == .stopped ? (r, a) : nil
            }
        }
    }
    func letter(_ seat: Int) -> String { ["A", "B", "C", "D"][order.firstIndex(of: seat) ?? seat] }
    func displayName(_ seat: Int) -> String {
        if anonymous { return "方案 \(letter(seat))" }
        return members[seat].name
    }

    init(conversation: Int, context: [RoomExcerpt], question: String, mode: RoomMode, members: [RoomSeat],
         freeDiscussion: Bool = false) {
        conversationID = conversation
        self.context = context
        self.mode = mode
        self.freeDiscussion = freeDiscussion && mode == .discuss
        self.members = members.enumerated().map { index, person in
            var seat = person
            seat.perspective = mode == .compare ? "" : seat.role(mode, index)
            return seat
        }
        rounds = [RoomRound(step: .opening, question: question, answers: members.indices.map { RoomAnswer(seat: $0) })]
        anonymous = mode == .compare
        order = anonymous ? members.indices.shuffled() : Array(members.indices)
    }

    /// 每次全体提问单独计轮，单独追问与综合不会启动接话。
    func wave(at index: Int) -> Int {
        index - (rounds[...index].lastIndex { $0.step != .exchange } ?? 0)
    }

    func nextRound(_ decision: RoomContinuation) -> RoomRound? {
        guard freeDiscussion == true, mode == .discuss, !anonymous,
              let last = rounds.last, last.complete, last.step != .synthesis,
              decision.wave == wave(at: rounds.count - 1) + 1,
              decision.wave <= RoomContinuation.limit + 1 else { return nil }
        let first = rounds[rounds.count - decision.wave]
        guard first.step == .opening || first.step == .followUp,
              first.answers.map(\.seat) == Array(members.indices) else { return nil }
        let question: String
        switch decision.step {
        case .exchange where decision.wave <= RoomContinuation.limit:
            let targets = Set(last.answers.compactMap { answer -> Int? in
                guard let target = answer.addressedTo, target != answer.seat, members.indices.contains(target) else { return nil }
                return target
            })
            guard !targets.isEmpty, decision.seats == targets.sorted() else { return nil }
            question = RoomContinuation.heading(decision.wave)
        case .synthesis where decision.seats == [0]:
            question = "请综合本次发言与后续讨论，保留分歧并回答本次提问。"
        default: return nil
        }
        return RoomRound(step: decision.step, question: question,
                         answers: decision.seats.map { RoomAnswer(seat: $0) }, reason: decision.reason)
    }

    mutating func adopt(_ content: String) {
        versions.append(draft)
        if versions.count > 12 { versions.removeFirst() }
        draft += (draft.isEmpty ? "" : "\n\n") + content
    }

    /// 本机服务重启后任务句柄已失效。保留所有已收到的文字，不自动重发请求。
    mutating func interrupt() {
        for r in rounds.indices {
            for i in rounds[r].answers.indices where rounds[r].answers[i].state.busy {
                // 只允许从接力里第一份尚未交付的稿子重试，后续成员继续等待它。
                let blocked = mode == .relay && r == 0 && i > 0 && rounds[r].answers[i-1].state != .done
                rounds[r].answers[i].state = blocked ? .blocked : .stopped
            }
        }
    }

    func validate() throws {
        guard (2...4).contains(members.count), Set(members.map(\.id)).count == members.count,
              order.count == members.count, Set(order) == Set(members.indices),
              !anonymous || (mode == .compare && rounds.count == 1),
              freeDiscussion != true || mode == .discuss,
              rounds.first?.step == .opening, rounds.first?.answers.map(\.seat) == Array(members.indices),
              conversationID > 0, context.count <= 8, rounds.allSatisfy({ turn in
                  (1...8000).contains(turn.question.unicodeScalars.count) &&
                  (1...members.count).contains(turn.answers.count) &&
                  (turn.step != .exchange || freeDiscussion == true) &&
                  turn.answers.allSatisfy { members.indices.contains($0.seat) && ($0.addressedTo.map(members.indices.contains) ?? true) }
              })
        else { throw Problem(error: "讨论记录不完整，原会话中的数据已保留。") }
    }
}

struct RoomExcerpt: Codable, Identifiable, Equatable {
    let id: String, role: String, content: String
    var name: String { role == "user" ? "我" : "助手" }
}

struct RoomEntry: Decodable, Identifiable {
    let id: UUID, title: String
    let modified: Int64
    var date: Date { Date(timeIntervalSince1970: Double(modified) / 1000) }
}

struct RoomIndex: Decodable {
    let rooms: [RoomEntry]
    let context: [RoomExcerpt]
}

struct SavedRoom: Decodable {
    let revision: Int
    var record: RoomRecord
}

/// 只比较两位成员实际交付的全文，保留空白和审稿意见。短稿逐字，长稿按行。
/// 限制差异算法的输入规模，避免长篇完全改写时占满内存。
struct RoomRevision {
    enum Kind { case kept, removed, added }
    struct Span {
        let kind: Kind
        var text: String
    }

    static func changes(from before: String, to after: String) -> [Span] {
        if before == after { return [Span(kind: .kept, text: after)] }
        if before.unicodeScalars.count + after.unicodeScalars.count <= 2_000 {
            return compare(Array(before), Array(after), render: { String($0) })
        }
        return lineChanges(from: before, to: after)
    }

    static func lineChanges(from before: String, to after: String) -> [Span] {
        func lines(_ text: String) -> [Substring] {
            var result = [Substring]()
            var start = text.startIndex
            for i in text.indices where text[i].isNewline {
                let end = text.index(after: i)
                result.append(text[start..<end])
                start = end
            }
            if start < text.endIndex { result.append(text[start...]) }
            return result
        }
        let old = lines(before), new = lines(after)
        guard old.count + new.count <= 1_000 else {
            return [Span(kind: .removed, text: before), Span(kind: .added, text: after)]
        }
        return compare(old, new, render: { String($0) })
    }

    private static func compare<T: Equatable>(_ old: [T], _ new: [T], render: (T) -> String) -> [Span] {
        let diff = new.difference(from: old)
        var removed = IndexSet(), added = IndexSet()
        for change in diff {
            switch change {
            case .remove(let i, _, _): removed.insert(i)
            case .insert(let i, _, _): added.insert(i)
            }
        }
        var spans = [Span]()
        func append(_ kind: Kind, _ value: T) {
            if spans.last?.kind != kind { spans.append(Span(kind: kind, text: "")) }
            spans[spans.count - 1].text += render(value)
        }
        var i = 0, j = 0
        while i < old.count || j < new.count {
            if removed.contains(i) { append(.removed, old[i]); i += 1 }
            else if added.contains(j) { append(.added, new[j]); j += 1 }
            else { append(.kept, new[j]); i += 1; j += 1 }
        }
        return spans
    }
}

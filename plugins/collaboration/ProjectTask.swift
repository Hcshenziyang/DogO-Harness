import Foundation

struct ProjectScope: Decodable {
    let owner, project, workspace, files, bytes, lead: Int
    let root, version: String
    let skipped: Int
    let examples: [String]
    let permission: PermissionMode
    var shortVersion: String { String(version.suffix(10)) }
    var coverage: String {
        "\(files) 个文本文件  ·  \(ByteCountFormatter.string(fromByteCount: Int64(bytes), countStyle: .file))"
    }
}

struct ProjectMember: Codable, Equatable {
    var agent: Int
    var name, model, task: String
    var paths: [String] = []
    var depends: [Int] = []
    var review_only = false

    init(_ seat: RoomSeat) {
        agent = seat.agentID
        name = seat.name
        model = seat.model
        task = seat.perspective
    }

    var pathText: String {
        get { paths.joined(separator: "\n") }
        set { paths = newValue.components(separatedBy: .newlines) }
    }

    var normalized: Self {
        var m = self
        m.paths = paths.map { path in
            var p = path.trimmingCharacters(in: .whitespacesAndNewlines)
            if p.hasPrefix("./") { p.removeFirst(2) }
            if p.count > 1 && p.hasSuffix("/") { p.removeLast() }
            return p
        }.filter { !$0.isEmpty }
        m.task = task.trimmingCharacters(in: .whitespacesAndNewlines)
        if review_only { m.paths = []; m.depends = [] }
        return m
    }

    static func dependencies(_ seats: [Self], _ seat: Int) -> [Int] {
        let m = seats[seat].normalized
        let overlap = (0..<seat).filter { i in
            m.paths.contains { a in seats[i].normalized.paths.contains { b in
                a == "." || b == "." || a == b || a.hasPrefix(b + "/") || b.hasPrefix(a + "/")
            } }
        }
        return Set(m.depends + overlap).sorted()
    }
}

enum ProjectKind: String, Codable {
    case research, proposal, execution
    var title: String {
        switch self {
        case .research: "项目研讨"
        case .proposal: "拟定计划"
        case .execution: "项目协作"
        }
    }
}
enum ProjectPhase: String, Decodable {
    case running, reveal, complete, ready, applied, paused, cancelled, failed
    var title: String {
        switch self {
        case .running: "进行中"
        case .reveal: "待揭晓"
        case .complete: "已完成"
        case .ready: "待确认写回"
        case .applied: "已写回"
        case .paused: "已暂停"
        case .cancelled: "已取消"
        case .failed: "需要处理"
        }
    }
}
enum ProjectStep: String, Decodable {
    case plan, research, exchange, follow, summary, develop, verify, review, discussCandidate = "discuss_candidate", observe
    var title: String {
        switch self {
        case .plan: "拟定计划"
        case .research: "查证"
        case .exchange: "自由讨论"
        case .follow: "追问"
        case .summary: "主持人综合"
        case .develop: "开发"
        case .verify: "隔离测试"
        case .review: "独立复核"
        case .discussCandidate: "候选研讨"
        case .observe: "界面核对"
        }
    }
}
struct ProjectNode: Decodable {
    let seat, attempt: Int
    let step: ProjectStep
    let deps: [Int]
    let state, question: String
    let chat, run: Int?
    let error: String?
    let result: Result?
    var wave: Int?
    struct Result: Decodable {
        let answer, error: String?
        let progress: Progress?
        let steps: [Trace]
        var addressedTo: Int?
        var passed: Bool?
    }
    struct Trace: Decodable {
        let name, state: String
        let path: String?
    }
    struct Progress: Decodable {
        let note, partial: String?
        let waiting: Bool?
        let approval: ApprovalRequest?
    }
    var status: RoomState { RoomState(rawValue: state) ?? .stopped }
    var stateLabel: String {
        if approval != nil { return "待审批" }
        if state == "blocked" { return "等待上游" }
        if state == "superseded" { return "旧版本" }
        if state == "waiting" { return "等待中" }
        if state == "running" { return "执行中" }
        return status.label
    }
    var answer: String { result?.answer ?? result?.progress?.partial ?? "" }
    var approval: ApprovalRequest? {
        guard let card = result?.progress?.approval, card.pending else { return nil }
        return card
    }
}

struct ProjectPlan: Decodable, Identifiable {
    let id, goal: String
    let revision, owner: Int
    let scope: ProjectScope
    let kind: ProjectKind
    let mode: RoomMode
    let phase: ProjectPhase
    let members: [ProjectMember]
    let context: [RoomExcerpt]
    let command, acceptance: String
    let nodes: [ProjectNode]
    let paths: [String]
    let candidate, issue: String?
    let anonymous: Bool
    var free_discussion: Bool?
    var free_reason: String?
    // 同一场对照每次打开的顺序一致，揭晓作者后维持原位。
    var order: [Int] {
        guard mode == .compare && kind == .research else { return Array(nodes.indices) }
        let ranks = Array(id.utf8)
        let first = nodes.indices.prefix(members.count).sorted { ranks[$0] < ranks[$1] }
        return first + Array(nodes.indices.dropFirst(members.count))
    }
    func name(_ i: Int) -> String {
        if anonymous { return "回答 " + String("ABCD".dropFirst(order.firstIndex(of: i) ?? 0).prefix(1)) }
        return members[nodes[i].seat].name
    }
    var needsApproval: Int? { nodes.firstIndex { $0.approval != nil } }

    /// 只按本轮实际投递的节点分组。追问可能重复用同一句话，不能跨越依赖或席位边界合并。
    struct Round: Identifiable {
        let id: Int
        var indices: [Int]
        var canFold = false
        var summarized = false
    }

    var rounds: [Round] {
        var groups: [Round] = []
        for i in order {
            let item = nodes[i]
            if let j = groups.last?.indices.last, nodes[j].step == item.step {
                let previous = nodes[j]
                let follow = [.follow, .discussCandidate].contains(item.step)
                    && item.question == previous.question && item.deps == previous.deps
                    && item.seat == previous.seat + 1
                if item.step == .research || item.step == .develop || follow ||
                    (item.step == .exchange && item.wave == previous.wave) {
                    groups[groups.count - 1].indices.append(i)
                    continue
                }
            }
            groups.append(Round(id: i, indices: [i]))
        }
        let summaries = nodes.filter { $0.step == .summary && $0.state == "done" }.map { Set($0.deps) }
        for i in groups.indices {
            let indices = groups[i].indices
            groups[i].canFold = (indices.count > 1 || nodes[groups[i].id].step == .exchange) && indices.allSatisfy {
                nodes[$0].state == "done" && nodes[$0].approval == nil
            }
            groups[i].summarized = summaries.contains { $0.isSuperset(of: indices) }
        }
        return groups
    }

    var canAsk: Bool {
        !anonymous && kind != .proposal && (phase == .complete || phase == .ready || (phase == .failed && candidate != nil))
    }

    /// 仅当最后的结果有明确归属时提供默认选择。浏览原文不会改变要交给执行计划的材料。
    func conclusions(picked: Set<Int>) -> [Int] {
        guard kind == .research && !anonymous else { return [] }
        if !picked.isEmpty {
            return picked.sorted().filter { nodes.indices.contains($0) && nodes[$0].state == "done" && nodes[$0].result?.passed != true }
        }
        guard let last = rounds.last, last.indices.count == 1, nodes[last.id].state == "done",
              nodes[last.id].result?.passed != true else { return [] }
        return [last.id]
    }
}

struct ProjectHistory: Decodable {
    let plans: [Entry]
    struct Entry: Identifiable, Decodable {
        let id, title: String
        let origin: String?
        let owner, revision: Int
        let active: Bool
        let modified: Int64
    }
}

struct ProjectChanges: Decodable {
    let version: String?
    let changes: [File]
    struct File: Identifiable, Decodable {
        var id: String { path }
        let path: String
        let before, after: String?
    }
}

struct SuggestedPlan: Decodable {
    struct TaskItem: Decodable {
        let task: String
        let paths: [String]
        let depends: [Int]?
    }
    let tasks: [TaskItem]
    let command, acceptance: String?
    static func parse(_ raw: String) -> SuggestedPlan? {
        guard let start = raw.firstIndex(of: "{"), let end = raw.lastIndex(of: "}"), start < end else { return nil }
        return try? JSONDecoder().decode(Self.self, from: Data(raw[start...end].utf8))
    }
}

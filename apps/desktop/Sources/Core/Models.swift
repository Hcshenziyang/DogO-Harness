import Foundation

struct Agent: Codable, Identifiable {
    let id: Int, model: String
    var revision: Int?, instructions: String?, memory: String?
    var preferences: AssistantPreferences?
}
struct Project: Codable, Identifiable {
    let id: Int, name: String, workspace_root: String?
}
struct FileWorkspace: Codable, Identifiable { let id: Int, root: String }
struct ProjectSpaces: Codable {
    let workspaces: [FileWorkspace]
    let default_workspace_id: Int?
}
struct Chat: Codable, Identifiable, Equatable {
    let id: Int, title: String
    var default_agent_id: Int
    let project_id: Int?
    var branch_group: String?
    var branch_parent_id, branch_position, branch_start: Int?
    var pinned: Bool?
    var archived: Bool?

    var displayTitle: String {
        let text = title.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        return text.isEmpty ? "未命名会话" : text
    }
}
struct CommandResult: Codable, Equatable {
    let stdout: String?, stderr: String?, exit_code: Int?, error: String?, truncated: Bool?
}
struct TimelineStep: Codable, Equatable, Identifiable {
    var error: String?
    let id: Int
    var result: CommandResult?
    let name: String, status: String
    let label: String?, agent_id: Int?
}
struct TurnReview: Codable, Equatable {
    struct Attempt: Codable, Equatable {
        let error, partial: String
    }
    var tokens: Int?
    let count, ms: Int
    let notes: [String]
    let failures: [Attempt]
}

struct Message: Codable {
    let id: String
    var retryable: Bool?
    var trace_id: Int?
    var timeline: [TimelineStep]?
    var review: TurnReview?
    var images: [String]?
    let role: String, content: String, agent_id: Int?
    let result: CommandResult?
    var status: String?
    var steering: String?
    var discussions: [RunDiscussion]?
    var discussion_id: Int?
    var question_position: Int?
    var paused_turn: PausedTurn?
    var continued_from: Int?

    private enum CodingKeys: String, CodingKey {
        case id, retryable, trace_id, timeline, review, images, role, content, agent_id
        case result, status, steering, discussions, discussion_id, question_position
        case paused_turn, continued_from
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        retryable = try values.decodeIfPresent(Bool.self, forKey: .retryable)
        trace_id = try values.decodeIfPresent(Int.self, forKey: .trace_id)
        timeline = try values.decodeIfPresent([TimelineStep].self, forKey: .timeline)
        review = try values.decodeIfPresent(TurnReview.self, forKey: .review)
        images = try values.decodeIfPresent([String].self, forKey: .images)
        role = try values.decode(String.self, forKey: .role)
        content = try values.decode(String.self, forKey: .content)
        agent_id = try values.decodeIfPresent(Int.self, forKey: .agent_id)
        result = try values.decodeIfPresent(CommandResult.self, forKey: .result)
        status = try values.decodeIfPresent(String.self, forKey: .status)
        steering = try values.decodeIfPresent(String.self, forKey: .steering)
        discussions = try values.decodeIfPresent([RunDiscussion].self, forKey: .discussions)
        discussion_id = try values.decodeIfPresent(Int.self, forKey: .discussion_id)
        question_position = try values.decodeIfPresent(Int.self, forKey: .question_position)
        paused_turn = try values.decodeIfPresent(PausedTurn.self, forKey: .paused_turn)
        continued_from = try values.decodeIfPresent(Int.self, forKey: .continued_from)
        if let decodedID = try values.decodeIfPresent(String.self, forKey: .id) {
            id = decodedID
        } else {
            // 兼容尚未升级的后台进程；新后台总是下发 position/trace 派生的稳定 ID。
            let seed = [role, content, "\(agent_id ?? 0)", "\(trace_id ?? -1)", "\(question_position ?? -1)", status ?? "", steering ?? ""]
                .joined(separator: "\u{1f}")
            id = "legacy-" + String(seed.hashValue, radix: 16)
        }
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(id, forKey: .id)
        try values.encodeIfPresent(retryable, forKey: .retryable)
        try values.encodeIfPresent(trace_id, forKey: .trace_id)
        try values.encodeIfPresent(timeline, forKey: .timeline)
        try values.encodeIfPresent(review, forKey: .review)
        try values.encodeIfPresent(images, forKey: .images)
        try values.encode(role, forKey: .role)
        try values.encode(content, forKey: .content)
        try values.encodeIfPresent(agent_id, forKey: .agent_id)
        try values.encodeIfPresent(result, forKey: .result)
        try values.encodeIfPresent(status, forKey: .status)
        try values.encodeIfPresent(steering, forKey: .steering)
        try values.encodeIfPresent(discussions, forKey: .discussions)
        try values.encodeIfPresent(discussion_id, forKey: .discussion_id)
        try values.encodeIfPresent(question_position, forKey: .question_position)
        try values.encodeIfPresent(paused_turn, forKey: .paused_turn)
        try values.encodeIfPresent(continued_from, forKey: .continued_from)
    }
}
struct ApprovalRequest: Codable, Identifiable, Equatable {
    enum Kind: String, Codable { case command, tool }
    let id: Int, kind: Kind, pending: Bool, once: Bool
    let rule: String?, model: String?, agent_id: Int?
    let command: String?, directory: String?, isolated: Bool?, background: Bool?, target: String?
    let tool: String?, source: String?, arguments: String?
    var origin: String?
    var worker_step: Int?
    var discussion_agent_id: Int?
    var workspace_id: String?
    var effective_mode: PermissionMode?

    var actor: String {
        if let id = discussion_agent_id { return "独立执行 Agent #\(id)" }
        return switch origin {
        case "assignment": "临时执行"
        case "review": "独立复核"
        case "main": "主执行"
        default: "DogO"
        }
    }

    var title: String {
        if kind == .tool {
            if source == "builtin", tool == "web_search" {
                return pending ? "请求联网搜索" : "正在联网搜索"
            }
            let origin = source == "mcp" ? "MCP" : "内置"
            return (pending ? "请求调用" : "正在调用") + " · " + origin + " · " + (tool ?? "")
        }
        if discussion_agent_id != nil { return pending ? "请求在独立副本执行" : "正在独立副本执行" }
        if target != nil { return "请求外部执行" }
        if background == true { return "申请启动后台服务，回合结束后继续运行" }
        return pending ? "请求执行本地命令" : "正在执行本地命令"
    }

    var notice: String {
        if kind == .tool {
            if source == "builtin", tool == "web_search" {
                return "以下搜索词和筛选条件会发送给外部搜索服务。请确认不含隐私或机密信息。"
            }
            return source == "mcp" ? "以下参数将发送给 MCP 服务。 " : "请核对本次调用的参数。 "
        }
        if discussion_agent_id != nil { return "仅在一次性副本中运行，命令产生的改动不会合并。 " }
        if target != nil { return "仅传输所列文件，远端命令可能访问目标主机和网络。 " }
        return isolated == true ? "隔离执行，限制文件范围并禁用网络。 " : "宿主命令可访问工作目录外的文件。 "
    }
}
struct Inference: Codable, Equatable {
    let model: String
    var effort = ""
}

struct AutomationBinding {
    var model: String?
    var workspace: Int?

    /// 无指定值时由触发服务读取最新默认设置，纯通知不带执行配置。
    func fields(run: Bool, current: Inference) -> [String: Any] {
        guard run else { return [:] }
        var values: [String: Any] = [:]
        if let workspace { values["workspace_id"] = workspace }
        if let model {
            values["inference"] = ["model": model, "effort": model == current.model ? current.effort : ""]
        }
        return values
    }
}

func effortName(_ value: String) -> String {
    value.isEmpty ? "自动" : value.lowercased()
}

/// 空预设表示自动。模型默认档位是运行时信息，不能代替用户的初始选择。
struct EffortScale {
    let values: [String]
    let selected: String?

    init(_ model: ModelChoice?, effort: String = "") {
        let levels = (model?.efforts ?? []).filter { !["", "auto", "persistent"].contains($0) }
        values = levels.isEmpty ? [] : [""] + levels
        selected = values.contains(effort) ? effort : nil
    }

    func adjacent(direction: Int) -> String? {
        guard let selected, let index = values.firstIndex(of: selected) else {
            return direction > 0 ? values.first : values.last
        }
        let next = index + direction
        return values.indices.contains(next) ? values[next] : nil
    }

    /// 鼠标、标签点击和拖动使用相同的吸附边界。
    func level(at fraction: CGFloat) -> String? {
        guard !values.isEmpty else { return nil }
        let position = min(1, max(0, fraction)) * CGFloat(values.count - 1)
        return values[Int(position.rounded())]
    }
}

struct TurnGuidance: Codable, Equatable {
    var images: [String]?
    let message: String, pending: Bool
}

/// 同一轮内和调度 Agent 的讨论。ordinal 只表示已提交调整，不表示执行 Agent 已完成修改。
struct RunDiscussion: Codable, Identifiable, Hashable {
    let id: Int
    let message, status: String
    let answer, reason, instruction: String?
    let ordinal: Int?
    let revisit_after, deadline_batch: Int?
    let agents: [Assignment]?

    // 只解码公开任务说明和服务端筛选后的摘要，不从私有报告或工具结果推断结论。
    struct Assignment: Codable, Identifiable, Hashable {
        let id: Int
        let message, reason, status: String
        let progress: String?
        let public_summary, public_blocker: String?
        let workspace_kind, freshness: String?
        let workspace_explicit, staged: Bool?

        /// 仅描述当时的分派和回执，不据此推断后续是否已合并。
        var workspaceLabel: String? {
            var parts = [String]()
            if workspace_kind == "shared", let workspace_explicit {
                parts.append(workspace_explicit ? "指定共享工作区" : "沿用共享工作区")
            } else if let kind = Supervision.workspaceKinds[workspace_kind ?? ""] {
                parts.append(kind)
            }
            if staged == true { parts.append("已暂存修改") }
            if freshness == "changed" { parts.append("资料已变化") }
            return parts.isEmpty ? nil : parts.joined(separator: " · ")
        }

        var outcome: RunOutcome {
            switch status {
            case "running": return RunOutcome(label: "执行中", tone: .neutral)
            case "paused": return RunOutcome(label: "已暂停", tone: .warning)
            case "completed": return RunOutcome(label: "已完成", tone: .success)
            case "partial": return RunOutcome(label: "部分完成", tone: .warning)
            case "blocked": return RunOutcome(label: "受阻", tone: .warning)
            case "failed": return RunOutcome(label: "失败", tone: .failure)
            case "stopped": return RunOutcome(label: "已停止", tone: .neutral)
            case "interrupted": return RunOutcome(label: "已中断", tone: .warning)
            default: return RunOutcome(label: "待核对", tone: .neutral)
            }
        }
    }

    var hasAssignments: Bool { agents?.isEmpty == false }

    var decisionLabel: String {
        if hasAssignments {
            if status == "failed" { return "独立分派 · 讨论失败" }
            return ordinal == nil ? "独立分派" : "独立分派 · 已提交执行调整"
        }
        switch status {
        case "answered": return ordinal == nil ? "未调整执行" : "已提交执行调整"
        case "failed": return "讨论失败"
        default: return "讨论待处理"
        }
    }

    /// 记录作答当时的约定，同时支持先下发变更、之后复查。不能据此推断复查已经发生。
    var revisitLabel: String? {
        guard status == "answered", let revisit_after, revisit_after > 0, let deadline_batch else { return nil }
        return "约定第 \(deadline_batch) 批工具调用后复查"
    }
}

struct RunActivity: Codable, Equatable {
    let kind: String, name: String
}

/// 任务和模型请求记录实际值，调度决策只包含这次指定的变更。这里的值不写回会话预设。
struct RunResources: Codable, Equatable {
    struct Targets: Codable, Equatable {
        let tokens, seconds: Int?
        let usd: Double?
        var label: String {
            var parts = [String]()
            if let tokens { parts.append("\(tokens) tokens") }
            if let seconds { parts.append("\(seconds) 秒") }
            if let usd { parts.append(String(format: "$%.4g", usd)) }
            return parts.isEmpty ? "清除用量目标" : "用量目标 · " + parts.joined(separator: " · ")
        }
    }
    let targets: Targets?
    struct Compression: Codable, Equatable {
        let mode: String
        let keep_turns, target_tokens: Int?

        var label: String {
            var parts = [["keep": "保留历史", "tools": "按目标精简工具结果", "summary": "摘要压缩"][mode] ?? mode]
            if mode == "summary", let turns = keep_turns {
                parts.append(turns == 0 ? "保留本轮对话" : "保留最近 \(turns) 轮对话")
            }
            if mode != "keep", let tokens = target_tokens, tokens > 0 {
                parts.append("目标 \(tokens) tokens")
            }
            return parts.joined(separator: " · ")
        }
    }

    let model, effort: String?
    let context_tokens, context_limit, growth_tokens, compactions, auto_reads: Int?
    let compression: Compression?
    let cause: String?

    var inferenceLabel: String? {
        let parts = [model, effort.map { "思考 " + effortName($0) }]
            .compactMap { $0 }.filter { !$0.isEmpty }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    var contextLabel: String? {
        var parts = [String]()
        if let tokens = context_tokens {
            let limit = context_limit.flatMap { $0 > 0 ? " / \($0)" : nil } ?? ""
            parts.append("上下文约 \(tokens)\(limit) tokens")
        }
        if let growth = growth_tokens, growth > 0 { parts.append("新增 \(growth)") }
        if let count = compactions, count > 0 { parts.append("累计压缩 \(count) 次") }
        if let count = auto_reads, count > 0 { parts.append("本次工具结果自动收短 \(count) 条") }
        if let cause, let reason = Supervision.causes[cause] { parts.append("触发原因 · " + reason) }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    var summary: String {
        [inferenceLabel, contextLabel, compression?.label, targets?.label].compactMap { $0 }.joined(separator: "\n")
    }
}

/// 步骤执行结束与验收、合并的实际结论分开显示。
struct RunOutcome: Equatable {
    enum Tone { case success, warning, failure, neutral }
    let label: String
    let tone: Tone
}

/// 一项用户任务可以有多次运行。续办时同时核对任务和末次运行，避免接到另一个窗口的新进度上。
struct TaskSnapshot: Codable, Equatable {
    struct Verification: Codable, Equatable {
        let status: String
        let evidence_batches: [Int]

        var outcome: RunOutcome {
            switch status {
            case "passed": RunOutcome(label: "验收通过", tone: .success)
            case "failed": RunOutcome(label: "验收未通过", tone: .failure)
            default: RunOutcome(label: "未能核验", tone: .warning)
            }
        }

        var details: String {
            let label = outcome.label
            guard !evidence_batches.isEmpty else { return label }
            return label + " · 工具批次 " + evidence_batches.map(String.init).joined(separator: "、")
        }
    }

    struct Experience: Codable, Equatable {
        let decisions, extra_calls: Int
        let verified_after_intervention: Bool
        let candidate: String?
    }

    let id, run, round: Int
    let goal, status: String
    let can_continue: Bool
    let continued_from, continued_by: Int?
    let automatic: Bool
    let acceptance: String?
    let permission_mode, effective_mode, limit: PermissionMode?
    let supervisor_enabled: Bool?
    let policy_version, supervisor_reason, pause_reason: String?
    let verification: Verification?
    let execution_status, delivery_status: String?
    let delivery_retryable: Bool?
    let experience: Experience?
    let resources: RunResources?

    var title: String { "任务 #\(id) · 第 \(round) 轮" }
    var execution: RunOutcome? {
        guard execution_status == "completed" else { return nil }
        return RunOutcome(label: "执行完成", tone: .success)
    }
    var acceptanceOutcome: RunOutcome? {
        if let verification { return verification.outcome }
        guard acceptance != nil, execution_status == "completed" || status == "succeeded" else { return nil }
        return RunOutcome(label: "尚未核验", tone: .warning)
    }
    var delivery: RunOutcome? {
        switch delivery_status {
        case "delivered": return RunOutcome(label: "已交付", tone: .success)
        case "failed": return RunOutcome(label: "交付失败", tone: .failure)
        case "pending": return RunOutcome(label: "等待交付", tone: .warning)
        default: return nil
        }
    }
    var deliveryRecoveryAction: String? {
        guard delivery_retryable == true, continued_by == nil else { return nil }
        switch delivery_status {
        case "failed": return "重试交付"
        case "pending": return "继续交付"
        default: return nil
        }
    }
    var limitReason: String? {
        guard limit != nil, supervisor_enabled == true,
              let reason = supervisor_reason?.trimmingCharacters(in: .whitespacesAndNewlines),
              !reason.isEmpty else { return nil }
        return "调度限制原因 · " + reason
    }
    var policyLabel: String? {
        guard let enabled = supervisor_enabled else { return nil }
        if !enabled { return supervisor_reason ?? "本轮未启用调度" }
        if let version = policy_version, !version.isEmpty {
            return "调度已启用 · 策略 " + version.prefix(8)
        }
        return "调度已启用"
    }
    var permissionLabel: String? {
        guard let mode = permission_mode else { return nil }
        return permissionLabel(ceiling: mode, actual: effective_mode)
    }
    func continuationCeiling(_ selected: PermissionMode) -> PermissionMode {
        permission_mode?.restricted(to: selected) ?? selected
    }
    func actualMode(ceiling: PermissionMode) -> PermissionMode {
        limit?.restricted(to: ceiling) ?? ceiling
    }
    func continuationLabel(_ selected: PermissionMode) -> String {
        let ceiling = continuationCeiling(selected)
        return permissionLabel(ceiling: ceiling, actual: actualMode(ceiling: ceiling))
    }
    private func permissionLabel(ceiling mode: PermissionMode, actual: PermissionMode?) -> String {
        var parts = ["主任务上限 " + mode.title]
        if let limit { parts.append("调度限制 " + limit.title) }
        if let current = actual, current != mode || limit != nil {
            parts.append("实际 " + current.title)
        }
        return parts.joined(separator: " · ")
    }
}

struct PausedTurn: Codable {
    var task: TaskSnapshot?
    var loop_pause: Bool?
    var images: [String]?
    var discussions: [RunDiscussion]?
    var can_resume: Bool?
    var continued_by: Int?
    let id: Int, message: String, unknown: Bool

    var successor: Int? { continued_by ?? task?.continued_by }
    var resumable: Bool { !unknown && can_resume != false && successor == nil }
}
struct Turn: Codable, Identifiable, Equatable {
    var task: TaskSnapshot?
    var images: [String]?
    let id: Int, agent_id: Int, status: String, message: String
    var workspace_id: Int?
    var inference: Inference?
    var partial: String?
    var commentary: String?
    var activity: RunActivity?
    var pausing: Bool?
    var steering: [TurnGuidance]?
    var discussions: [RunDiscussion]?
    var timeline: [TimelineStep]?
    var review: TurnReview?
    var running_model: String?
    var executionModel: String? { task?.resources?.model ?? running_model }
    var permission_mode: PermissionMode?
    var can_steer: Bool?
    var acceptsGuidance: Bool { status == "running" && can_steer == true }
    var can_discuss: Bool?
    var acceptsDiscussion: Bool { status == "running" && can_discuss == true && pausing != true }
    var command: ApprovalRequest?

    /// 调度 Agent 的调整已随对应讨论展示，避免再显示成用户亲自发送的补充。
    var userGuidance: [(offset: Int, element: TurnGuidance)] {
        let generated = Set((discussions ?? []).compactMap(\.ordinal))
        return (steering ?? []).enumerated().filter { !generated.contains($0.offset + 1) }
    }
}
struct Failure: Codable { var images: [String]?; let id: Int, message: String, error: String, agent_id: Int; var workspace_id: Int?; var inference: Inference? }
struct ProgressState: Codable {
    var turns: [Turn]
    let last_failure: Failure?
}
struct SessionNotice: Codable, Identifiable {
    let id, chat, agent: Int
    let source, text, status: String
    let error, return_error: String?
}
struct History: Codable {
    var latest_task: TaskSnapshot?
    var notifications: [SessionNotice]?
    var earlier: Int?
    var paused: PausedTurn?
    var messages: [Message]
    let conversation: Chat
    var progress: ProgressState

    // 新版暂停卡按原提问位置展示。仅当当前页没有相应记录时才补画旧版的单条暂停。
    var standalonePause: PausedTurn? {
        guard let paused, !progress.turns.contains(where: { $0.id == paused.id }),
              !messages.contains(where: { $0.paused_turn?.id == paused.id || $0.trace_id == paused.id }) else { return nil }
        return paused
    }

    func pausedRun(_ id: Int) -> PausedTurn? {
        messages.first { $0.paused_turn?.id == id }?.paused_turn ?? (paused?.id == id ? paused : nil)
    }

    // 调度在新运行开始后才决定是否续办。进度先到达时，旧页仍可能只有原来的暂停快照。
    func successor(of id: Int) -> Int? {
        if let turn = progress.turns.first(where: { $0.task?.continued_from == id }) { return turn.id }
        if let latest_task, latest_task.continued_from == id { return latest_task.run }
        if let next = messages.first(where: { $0.continued_from == id }) {
            return next.paused_turn?.id ?? next.trace_id
        }
        return nil
    }

    func shows(_ message: Message) -> Bool {
        guard message.discussion_id == nil else { return false }
        guard let paused = message.paused_turn else { return true }
        return !progress.turns.contains { $0.id == paused.id }
    }

    // 每轮只列一次提问；引导、工具步骤和回答留在正文里。
    var questions: [TranscriptQuestion] {
        var items = messages.compactMap { message -> TranscriptQuestion? in
            guard shows(message), message.role == "user", message.steering == nil, message.result == nil else { return nil }
            return TranscriptQuestion(id: message.transcriptID, text: message.content, position: message.question_position)
        }
        if let paused = standalonePause { items.append(.init(id: .turn(paused.id), text: paused.message)) }
        items += progress.turns.map { .init(id: .turn($0.id), text: $0.message) }
        return items
    }

    // 生成结束时后台只刷新最近一页。按重叠消息接回用户已展开的历史，避免跳转目标消失。
    mutating func retainEarlierPages(from previous: History) {
        guard conversation.id == previous.conversation.id, earlier != nil,
              let first = messages.first(where: { $0.paused_turn == nil && $0.steering == nil }) ?? messages.first,
              let boundary = previous.messages.firstIndex(where: { $0.id == first.id }) else { return }
        // 暂停卡后紧跟它的补充指令。刷新或恢复该轮时整组替换，避免旧页遗留孤立的补充。
        let current = Set(messages.compactMap { $0.paused_turn?.id ?? $0.trace_id } + progress.turns.map(\.id))
        var replaced = false
        let prefix = previous.messages[..<boundary].filter { row in
            if row.steering == nil { replaced = row.paused_turn.map { current.contains($0.id) } ?? false }
            return !replaced
        }
        messages.insert(contentsOf: prefix, at: 0)
        earlier = previous.earlier
    }
}

extension Message {
    var transcriptID: TranscriptQuestion.ID { paused_turn.map { .turn($0.id) } ?? .message(id) }
}

extension Turn {
    var transcriptID: TranscriptQuestion.ID { .turn(id) }
}

struct TranscriptQuestion: Identifiable {
    enum ID: Hashable { case message(String), turn(Int) }
    let id: ID
    let text: String
    var position: Int? = nil

    var preview: String {
        let title = text.prefix(160).split(whereSeparator: \.isWhitespace).joined(separator: " ")
        return title.isEmpty ? "图片提问" : title
    }
}
struct Agents: Codable {
    let agents: [Agent], default_agent_id: Int
    var current: Agent? { agents.first { $0.id == default_agent_id } }
}
struct Projects: Codable { let projects: [Project] }
struct Chats: Codable {
    let conversations: [Chat]
    var next: String?
}
struct Problem: LocalizedError, Codable {
    static let localTimeout = "本地请求超时，请先核对操作结果"
    let error: String
    var errorDescription: String? { error }
}


struct ActivityList: Decodable { let tasks: [LiveTask] }
struct LiveTask: Decodable, Identifiable, Equatable {
    let id: Int, status: String, chat: Chat
    let kind: String?, name: String?, pending: Bool, question: Bool?
}
struct RunHistory: Decodable {
    var runs: [SavedRun]
    var earlier_run: Int?

    // 只在回合开始、结束或暂停等边界刷新列表，流式正文和工具步骤由单轮追踪处理。
    struct Revision: Equatable {
        let active: [Int]
        let paused: [Int]
        let continuations: [Int: Int]
        let failed, latest: Int?
        let lastMessage: String?

        init(_ history: History?, focused: Int?) {
            func included(_ id: Int?) -> Int? { focused == nil || focused == id ? id : nil }
            active = history?.progress.turns.compactMap { included($0.id) } ?? []
            var ids = history?.messages.compactMap { included($0.paused_turn?.id) } ?? []
            if let extra = included(history?.standalonePause?.id) { ids.append(extra) }
            paused = ids
            // 续办关系可能在同一运行中才确定。列表和关联两端都应刷新，普通正文增量不触发重载。
            var links = [Int: Int]()
            func link(_ from: Int?, _ to: Int?) {
                guard let from, let to, focused == nil || focused == from || focused == to else { return }
                links[from] = to
            }
            for message in history?.messages ?? [] {
                link(message.paused_turn?.id, message.paused_turn?.successor)
                link(message.continued_from, message.trace_id ?? message.paused_turn?.id)
            }
            link(history?.paused?.id, history?.paused?.successor)
            link(history?.latest_task?.continued_from, history?.latest_task?.run)
            for turn in history?.progress.turns ?? [] { link(turn.task?.continued_from, turn.id) }
            continuations = links
            failed = included(history?.progress.last_failure?.id)
            latest = focused == nil ? history?.latest_task?.run : nil
            lastMessage = focused == nil ? history?.messages.last?.id : nil
        }
    }

    // 最新页前移后，保留已加载的连续旧页。查看旧回合或主动折叠时不抢走选择。
    mutating func refresh(_ page: RunHistory, selected: Int?, paged: Bool = false) -> Int? {
        let following = runs.isEmpty || selected == runs.last?.id
        if let start = page.earlier_run, start == page.runs.first?.id,
           paged || selected.map({ $0 < start }) == true,
           let index = runs.firstIndex(where: { $0.id == start }), index > 0 {
            runs.replaceSubrange(index..., with: page.runs)
        } else {
            self = page
        }
        if following { return runs.last?.id }
        return runs.contains(where: { $0.id == selected }) ? selected : nil
    }
}
struct RunStats: Decodable, Equatable {
    let count, calls, tokens, cached, input, output: Int
    let background_calls: Int?
    let estimated, unknown, loop_pause: Bool

    var callSummary: String {
        guard let background = background_calls, background > 0, background <= calls else { return "模型请求 \(calls) 次" }
        return "模型请求共 \(calls) 次 · 前台 \(calls - background) 次 · 后台 \(background) 次"
    }
}
struct SavedRun: Decodable, Identifiable, Equatable {
    var task: TaskSnapshot?
    var stats: RunStats?
    let id: Int
    let message: String
    let status: String
    var steps: [SavedStep]
    var detached: Bool?
    var has_changes: Bool?
    let error: String?

    // 增量包含游标步骤。若它已滑出最新一页，直接使用完整的新页。
    func merging(_ update: SavedRun, since: Int?, limit: Int) -> SavedRun {
        guard let since, update.steps.first?.step_id == since else { return update }
        var result = update
        let prefix = steps.prefix { ($0.step_id ?? 0) < since }
        result.steps.insert(contentsOf: prefix.suffix(max(0, limit - update.steps.count)), at: 0)
        return result
    }
}
struct ModelUsage: Decodable, Equatable {
    let input: Int?, output: Int?, total: Int?
    let tokens: Int, estimated: Bool, retries: Int, model: String, usd: Double?
}
/// 字段来自模型请求的失败诊断。没有建立连接时 transport 可以为空。
struct RunAttempt: Decodable {
    struct Transport: Decodable {
        let `protocol`: String?
        let http_status, headers_ms, first_content_ms, idle_ms, stream_bytes: Int?
        let streaming: Bool?
    }
    let attempt: Int
    let cause: String
    let elapsed_ms: Int?
    let transport: Transport?
    let partial, retrying: Bool?
}

/// 存储里的 detail 是字符串。解码一次，较早或未知工具的字段仍可按原文展示。
struct RunDetail: Decodable, Equatable {
    struct Fields: Decodable {
        struct Policy: Decodable { let rule: String?; let action: String? }
        let resources: RunResources?
        let input_bytes, omitted, compacted_reads, compacted_batches, calibrated_input_tokens: Int?
        let staged: Bool?
        let query_chars, limit: Int?
        let jobs: [String]?
        let agent_id: Int?
        let message: String?
        let operation, kind, workspace_id: String?
        let files: Int?
        let attempt_errors: [RunAttempt]?
        let path, root, command, approval, scope, cwd, name: String?
        let policy: Policy?

        /// 总数包含自动收短的工具结果。全部为自动处理时，上下文用量里已显示过。
        var toolResultTotal: String? {
            guard let count = compacted_reads, count > (resources?.auto_reads ?? 0) else { return nil }
            return "本次共收短 \(count) 条工具结果"
        }

        var compactedBatchLabel: String? {
            guard let count = compacted_batches, count > 0 else { return nil }
            return "已整理本轮 \(count) 批工具记录"
        }
    }
    let text: String
    let fields: Fields?

    init(from decoder: Decoder) throws {
        text = try decoder.singleValueContainer().decode(String.self)
        fields = try? JSONDecoder().decode(Fields.self, from: Data(text.utf8))
    }

    static func == (lhs: RunDetail, rhs: RunDetail) -> Bool { lhs.text == rhs.text }
}

struct StepResultPage: Decodable {
    let text: String
    let total: Int
    let next: Int?
}

struct SavedStep: Decodable, Equatable {
    var step_id: Int?
    var usage: ModelUsage?
    var wait_ms: Int?
    var duration_ms: Int?
    var offset_ms: Int?
    var span_ms: Int?
    let agent_id: Int?
    let call_id: String?
    let detail: RunDetail?
    let result: String?
    let result_bytes: Int?
    let kind: String
    let name: String
    let status: String

    // 调度对话和分段复盘以 control 步骤记账，时间轴上仍是模型请求。
    var isModelRequest: Bool {
        kind == "model" || (kind == "control" && (usage != nil || name == "supervisor_dialogue"
            || name == "supervisor_discussion" || name == "supervisor_review_page"
            || (name == "supervisor_assignment" && detail?.fields?.agent_id != nil)))
    }

    /// estimated 只说明总量是否估算。上游单独报告的输入量仍然可用。
    var reportedInputLabel: String? {
        guard kind == "model" else { return nil }
        var parts = [String]()
        if let previous = detail?.fields?.calibrated_input_tokens, previous > 0 {
            parts.append("前次实际输入 \(previous) tokens（用于校准）")
        }
        if let current = usage?.input, current > 0 {
            parts.append("本次实际输入 \(current) tokens")
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    var workspaceOperation: String? {
        guard kind == "control", name == "supervisor_workspace" else { return nil }
        return Supervision.workspaceOperations[detail?.fields?.operation ?? ""] ?? "工作区管理"
    }

    /// 联网搜索的审计只展示请求规模，未知或截断的详情不能回退到原始参数。
    var webSearchSummary: String? {
        guard name == "web_search", kind == "tool" else { return nil }
        var parts: [String] = []
        if let count = detail?.fields?.query_chars, count > 0 { parts.append("搜索词 \(count) 字符") }
        if let limit = detail?.fields?.limit, limit > 0 { parts.append("最多 \(limit) 条结果") }
        return parts.isEmpty ? "联网搜索" : parts.joined(separator: " · ")
    }

    var controlDetail: String? {
        // 工作区步骤禁止回退到原始参数，未知类型和截断信息仍使用中文标题。
        if let workspaceOperation {
            guard let kind = Supervision.workspaceKinds[detail?.fields?.kind ?? ""] else { return workspaceOperation }
            return workspaceOperation + " · " + kind
        }
        guard kind == "control", let text = detail?.text else { return nil }
        switch name {
        case "supervisor_dialogue": return Supervision.dialoguePhases[text]
        case "supervisor_discussion": return text
        case "supervisor_assignment":
            guard let id = detail?.fields?.agent_id, let message = detail?.fields?.message else { return nil }
            return "执行 Agent #\(id) · " + message
        case "supervisor_merge":
            if detail?.fields?.workspace_id != nil {
                return detail?.fields?.files.map { "合并到共享工作区 · \($0) 个文件" } ?? "合并到共享工作区"
            }
            guard let id = detail?.fields?.agent_id, let count = detail?.fields?.files else { return nil }
            return "执行 Agent #\(id) · 合并 \(count) 个文件"
        case "supervisor_review_page": return "复盘进度 · " + text
        case "supervisor_decision": return Supervision.causes[text].map { "唤醒原因 · " + $0 }
        case "context_fallback": return Supervision.causes[text].map { "触发原因 · " + $0 }
        default: return nil
        }
    }

    var outcome: RunOutcome? {
        if workspaceOperation != nil, let result, let receipt = Supervision.WorkspaceReceipt.decode(result) {
            switch receipt.status {
            case "rejected": return RunOutcome(label: "操作被拒绝", tone: .warning)
            case "unknown": return RunOutcome(label: "结果待核对", tone: .warning)
            default: break
            }
        }
        if kind == "control", name == "supervisor_discussion", status == "failed" {
            return RunOutcome(label: "讨论请求失败", tone: .failure)
        }
        if kind == "control", name == "supervisor_dialogue", status == "failed" {
            return RunOutcome(label: detail?.text == "delivery" ? "交付请求失败" : "调度请求失败", tone: .failure)
        }
        guard status == "completed" else { return nil }
        if kind == "tool", detail?.fields?.staged == true {
            return RunOutcome(label: "已暂存", tone: .neutral)
        }
        guard kind == "control" else { return nil }
        let unavailable = RunOutcome(label: "结果待核对", tone: .warning)
        switch name {
        case "executor_stage", "executor_verification":
            return (try? JSONDecoder().decode(TaskSnapshot.Verification.self, from: Data((result ?? "").utf8)))?.outcome ?? unavailable
        case "supervisor_parallel_result":
            return (try? JSONDecoder().decode(Supervision.ParallelResult.self, from: Data((result ?? "").utf8)))?.outcome ?? unavailable
        default: return nil
        }
    }
}

struct Server: Decodable, Identifiable {
    let id: Int, revision: Int, name: String, connected: Bool
    let profile_key: String, type: String, can_reconnect: Bool
    var max_concurrency: Int?
    var auto_reconnect: Bool?
    let tools: [String], enabled_tools: [String], unavailable_tools: [String]
}
struct Servers: Decodable { let servers: [Server] }


struct ModelChoice: Decodable, Identifiable {
    let id: String, label: String, efforts: [String]
    /// 模型名与来源分开保存，选择器可以只显示名称，也可以并排标出来源。
    var name: String = "", source: String = "", source_id: String = ""
    var image_mode: String?
}

extension ModelChoice {
    // 只调整展示名，模型路由仍使用原始 ID。
    var menuName: String {
        let name = self.name.isEmpty ? label.components(separatedBy: " · ").first ?? label : self.name
        guard name.hasPrefix("GPT-"), let separator = name.lastIndex(of: "-"),
              separator > name.index(name.startIndex, offsetBy: 3) else { return name }
        return String(name[..<separator]) + " " + String(name[name.index(after: separator)...])
    }
    /// 「模型 · 来源」，用于模型选择和默认设置。
    var sourcedName: String { source.isEmpty ? menuName : menuName + " · " + source }
}

/// 一个模型订阅、本机服务或 API 连接以及它披露到选择器的模型。
struct ModelSource: Decodable, Identifiable, Equatable {
    let id: String
    var name: String, kind: String, state: String, detail: String
    var editable: Bool
    var models: [SourceModel]
    var exposed: Int { models.filter(\.exposed).count }
}
struct SourceModel: Decodable, Identifiable, Equatable {
    let id: String
    var name: String, exposed: Bool
}
/// 设置接口同步提供的命令行模型元数据，界面不再硬编码 CLI 名称或登录命令。
struct CliAdapter: Decodable, Equatable {
    let id: String
    var name: String, key: String, path: String, login: String
    var configured: Bool
}
struct ModelSources: Decodable {
    let sources: [ModelSource]
    var warning: String?
    var cli: [CliAdapter]?
}

/// 一个来源内的所有模型共享额度。只回传用户修改的值，保留其他窗口调整过的来源。
struct ModelConcurrency: Decodable, Equatable {
    let global: Int
    let sources: [String: Int]

    struct Draft {
        static let range = 1...256
        let saved: ModelConcurrency?
        var global: String
        var sources: [String: String]

        init(_ saved: ModelConcurrency? = nil) {
            self.saved = saved
            global = saved.map { String($0.global) } ?? ""
            sources = saved?.sources.mapValues(String.init) ?? [:]
        }

        static func limit(_ text: String) -> Int? {
            guard let n = Int(text), range.contains(n) else { return nil }
            return n
        }

        var changes: [String: Any]? {
            guard let saved, let total = Self.limit(global) else { return nil }
            var body = [String: Any]()
            if total != saved.global { body["global"] = total }
            var changed = [String: Int]()
            for (id, text) in sources {
                guard let n = Self.limit(text) else { return nil }
                if n != saved.sources[id] { changed[id] = n }
            }
            if !changed.isEmpty { body["sources"] = changed }
            return body
        }

        var edited: Bool { saved != nil && changes?.isEmpty != true }
    }
}

struct AssistantPreferences: Codable, Equatable {
    var effort = ""
    var history_mode = "same"
    var skill_mode = "auto"
    var skills = Set<String>()
}
struct SkillInfo: Decodable, Identifiable {
    var id: String { name }
    var name: String
    var global: Bool { name.hasPrefix("global/") }
    let path: String, description: String
    var body: String?, version: String?, revision: String?, issue: String?, kind: String?
    var kindName: String { kind == "role" ? "角色" : "技能" }
    var requires: [String]?
    var dependencies: Set<String> {
        Set((requires ?? []).map { (global ? "global/" : "") + $0.prefix { $0 != "@" } })
    }
}
struct SkillCatalog: Decodable { let skills: [SkillInfo] }
struct AssistantTools: Codable, Equatable {
    var revision = 0
    var memory_update = false
    var read_file = false
    var write_file = false
    var run_command = false
    var auto_directory_queries = false
    var computer_use = false
    var web_search: Bool?
    var web_search_configured: Bool?

    /// 缺少本机连接时不改变已保存的授权，旧服务也不会显示可用的搜索开关。
    var webSearchEnabled: Bool {
        get { web_search_configured == true && web_search != false }
        set { web_search = newValue }
    }

    var editablePolicy: AssistantTools {
        var policy = self
        policy.web_search_configured = nil
        return policy
    }
}
struct ModelChoices: Decodable { let models: [ModelChoice]; var warning: String? }

struct ExecutionSettings: Decodable {
    var rules: Rules
    var grants: [Grant]
    struct Rules: Codable, Equatable {
        var revision: Int
        var sandbox: Bool
        var allow_commands: [String]
        var execution: String
        var transfer: [String]
    }
    struct Grant: Decodable, Identifiable {
        let id: Int, workspace_id: Int, directory: String, scope: String, command: String, expires_at: Int, isolated: Bool
    }
    static func scopeLabel(_ scope: String) -> String {
        ["task": "本轮运行", "workspace": "当前目录", "session": "会话", "once": "单次",
         "trusted_workspace": "工作区信任", "full": "完全放行", "allowlist": "允许列表", "directory": "目录查询"][scope] ?? scope
    }
}

enum BuildVersion {
    static func components(_ version:String) -> [Int]? {
        let pieces=version.split(separator:".",omittingEmptySubsequences:false)
        guard pieces.count==3, pieces.allSatisfy({ !$0.isEmpty && $0.allSatisfy(\.isNumber) }),
              pieces.compactMap({Int($0)}).count==3 else { return nil }
        return pieces.compactMap{ Int($0) }
    }
    static func newer(_ candidate:String,than current:String)->Bool {
        guard let left=components(candidate),let right=components(current) else { return false }
        return right.lexicographicallyPrecedes(left)
    }
}

enum PermissionMode: String, CaseIterable, Codable {
    case readOnly = "read_only", manual, workspace, full

    func restricted(to other: Self) -> Self {
        Self.allCases.first { $0 == self || $0 == other } ?? .readOnly
    }

    var title: String {
        switch self {
        case .readOnly: "只读"
        case .manual: "手动审批"
        case .workspace: "工作区信任"
        case .full: "完全放行"
        }
    }

    var icon: String {
        switch self {
        case .readOnly: "lock"
        case .manual: "hand.raised"
        case .workspace: "checkmark.shield"
        case .full: "exclamationmark.triangle"
        }
    }
}

/// 首屏只依赖本地时钟和窗口状态。问候不触发请求，也不进入会话历史。
enum HomeGreeting {
    static func title(hour: Int, first: Bool, project: String?) -> String {
        if first && project == nil { return "你好，我是 DogO。" }
        let greeting = switch hour {
        case 5..<11: "早上好"
        case 11..<14: "中午好"
        case 14..<18: "下午好"
        case 18..<24: "晚上好"
        default: "夜深了"
        }
        if let project { return "\(greeting)，在 \(project) 中开始" }
        return "\(greeting)，今天想做点什么？"
    }
}

/// 配对凭据由本地服务保管，设置页只接收设备编号和同步状态。
struct KnowledgeSyncStatus: Decodable {
    let available, paired, enabled: Bool
    let device_id, last_error: String?
    let last_sync: Int?
    let pending, received: Int
    let projects: [String: String]

    enum CodingKeys: CodingKey {
        case available, paired, enabled, device_id, last_error, last_sync, pending, received, projects
    }

    init(from decoder: Decoder) throws {
        let data = try decoder.container(keyedBy: CodingKeys.self)
        available = try data.decode(Bool.self, forKey: .available)
        paired = try available && data.decode(Bool.self, forKey: .paired)
        enabled = try paired && data.decode(Bool.self, forKey: .enabled)
        device_id = try paired ? data.decode(String.self, forKey: .device_id) : nil
        last_error = try data.decodeIfPresent(String.self, forKey: .last_error)
        last_sync = try data.decodeIfPresent(Int.self, forKey: .last_sync)
        pending = try paired ? data.decode(Int.self, forKey: .pending) : 0
        received = try paired ? data.decode(Int.self, forKey: .received) : 0
        projects = try paired ? data.decode([String: String].self, forKey: .projects) : [:]
    }

    static func accepts(endpoint: String) -> Bool {
        guard let url = URLComponents(string: endpoint),
              url.scheme?.lowercased() == "https", let host = url.host, !host.isEmpty,
              url.user == nil, url.password == nil, url.query == nil, url.fragment == nil else { return false }
        return !endpoint.contains(where: { $0.isWhitespace || $0.isNewline })
    }

    static func mappingIssue(_ projects: [String: String]) -> String? {
        let allowed = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._-"
        for value in projects.values {
            guard (1...64).contains(value.utf8.count),
                  value.allSatisfy({ $0.isASCII && allowed.contains($0) }) else {
                return "别名限 1–64 个英文字母、数字、点、下划线或短横线。"
            }
        }
        return Set(projects.values).count == projects.count ? nil : "本机的不同项目请使用不同别名。"
    }
}

/// 手动查看时才请求的摘要快照。只接收显示字段，导出不读取会话、工具回执、设备或连接配置。
struct SharedKnowledgePage: Decodable {
    struct Item: Decodable {
        enum Direction: String, Decodable { case sent, received }
        enum Scope: String, Decodable { case global, project }
        enum RecordType: String, Decodable { case knowledge, proposal }
        let direction: Direction
        let scope: Scope
        let project: String?
        let version: Int
        let kind, topic, content: String
        let expires_at: Int?
        let record_type: RecordType

        var label: String {
            record_type == .proposal ? "提议 · 仅供人工评估" : "经验"
        }
        var metadata: String {
            let origin = direction == .sent ? "本机共享" : "已接收"
            let range = scope == .global ? "通用" : "项目 " + (project ?? "未关联")
            let expiry = expires_at.map { " · 到期 " + Date(timeIntervalSince1970: TimeInterval($0)).ISO8601Format() } ?? ""
            return "\(origin) · \(range) · \(kind) · v\(version)\(expiry)"
        }
    }

    let items: [Item]
    let truncated: Bool?

    func matching(_ query: String) -> [Item] {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if term.isEmpty { return items }
        return items.filter { item in
            [item.topic, item.content, item.kind, item.project ?? "", item.label].contains { $0.localizedCaseInsensitiveContains(term) }
        }
    }

    func markdown(for visible: [Item]) -> String {
        var output = "# DogO 共享内容\n\n本次导出 \(visible.count) 条，仅供本人查阅。\n"
        if truncated == true { output += "\n仅包含本次加载范围内的条目。\n" }
        for (index, item) in visible.enumerated() {
            output += "\n## \(index + 1) · \(item.label)\n\n"
            // 将外部正文逐行缩进成纯文本块，链接、图片和 HTML 均不作为 Markdown 渲染。
            for text in [item.metadata, item.topic, "", item.content] {
                for line in text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline) {
                    output += "    \(line)\n"
                }
            }
        }
        return output
    }
}

/// 只有改进建议使用固定的三类。评估结果仅供人工管理，不改变调度策略。
struct ImprovementProposal: Identifiable, Decodable {
    enum Kind: String, CaseIterable, Decodable {
        case newTool = "new_tool", builtin = "builtin_tool", core = "harness_core"
        var title: String {
            switch self {
            case .newTool: "新增工具"
            case .builtin: "修改内置工具"
            case .core: "修改 Harness 核心"
            }
        }
    }
    enum Status: String, CaseIterable, Decodable {
        case pending, accepted, declined
        var title: String {
            switch self {
            case .pending: "待评估"
            case .accepted: "已采纳"
            case .declined: "暂不采纳"
            }
        }
    }
    let id, source_run, conversation_id: Int
    let topic, content, conversation_title: String
    let project_name: String?
    let kind: Kind
    let status: Status
    let run_at: TimeInterval

    var sourceTitle: String {
        [project_name, conversation_title].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

struct ProposalInbox: Decodable {
    struct Counts: Decodable {
        let pending, accepted, declined: Int
        func count(_ status: ImprovementProposal.Status?) -> Int {
            switch status {
            case .pending: pending
            case .accepted: accepted
            case .declined: declined
            case nil: pending + accepted + declined
            }
        }
    }
    let items: [ImprovementProposal]
    let total: Int
    let counts: Counts
}

struct ProposalQuery: Equatable {
    static let pageSize = 30
    var offset = 0
    var keyword = "" { didSet { offset = 0 } }
    var status: ImprovementProposal.Status? { didSet { offset = 0 } }
    var kind: ImprovementProposal.Kind? { didSet { offset = 0 } }
    var text: String { keyword.trimmingCharacters(in: .whitespacesAndNewlines) }
    var filtered: Bool { !text.isEmpty || status != nil || kind != nil }
    var path: String {
        var url = "supervisor/proposals?offset=\(offset)&limit=\(Self.pageSize)"
        if let status { url += "&status=\(status.rawValue)" }
        if let kind { url += "&kind=\(kind.rawValue)" }
        if !text.isEmpty, let encoded = text.addingPercentEncoding(withAllowedCharacters: .alphanumerics) {
            url += "&q=" + encoded
        }
        return url
    }
}

/// 只在展开执行追踪中的经验详情时读取。已失效条目可能仅剩编号和版本。
struct RunLearning: Decodable {
    struct Entry: Decodable {
        let id, version, source_run: Int?
        let op, kind, topic, content, origin: String?
        let status: ImprovementProposal.Status?
        let task_only: Bool?
        let expires_at: TimeInterval?

        var heading: String {
            let operations = ["create": "新增", "update": "更新", "merge": "合并",
                              "forget": "已遗忘", "expire": "已过期", "merged": "已并入其他条目"]
            // 只有人工提议有固定类型；记忆分类原样显示调度 Agent 自己的命名。
            let number = id.map { "#\($0)" + (version.map { " v\($0)" } ?? "") }
            let title = kind.map { ImprovementProposal.Kind(rawValue: $0)?.title ?? $0 }
            return [op.map { operations[$0] ?? $0 }, title, number, status?.title]
                .compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
        }

        var expiry: Date? { expires_at.map(Date.init(timeIntervalSince1970:)) }
        private var retired: Bool { op == "expire" || op == "forget" || op == "merged" }

        func canShowContent(at now: Date) -> Bool {
            !retired && (expiry.map { now < $0 } ?? true)
        }

        func metadata(at now: Date) -> String {
            var labels = [String]()
            if origin == "foreground" { labels.append("任务中写入") }
            if origin == "reflection" { labels.append("后台复盘") }
            if let run = source_run { labels.append("来源运行 #\(run)") }
            if canShowContent(at: now) {
                if let task_only { labels.append(task_only ? "仅本任务" : "同一授权范围内可跨任务使用") }
                if let expiry {
                    labels.append("保留至 " + expiry.formatted(date: .abbreviated, time: .standard))
                } else if task_only != nil {
                    labels.append("保留至主动遗忘")
                }
            } else if !retired {
                labels.append("已过期")
            }
            return labels.joined(separator: " · ")
        }
    }

    struct Decision: Decodable {
        let action, cause, reason, learning: String?
        let memory_write_count: Int?
        let memory_write_rejected: Bool?
        let recalled, applied: [Int]?
        let versions: [String: Int]?

        var heading: String {
            let phase = cause.map { Supervision.dialoguePhases[$0] ?? Supervision.causes[$0] ?? $0 }
            let label = action.map { Supervision.dialogueActions[$0] ?? Supervision.processActions[$0] ?? $0 }
            return [phase, label].compactMap { $0 }.joined(separator: " · ")
        }

        var references: [String] {
            func names(_ ids: [Int]) -> String {
                ids.map { id in
                    "#\(id)" + (versions?[String(id)].map { " v\($0)" } ?? "")
                }.joined(separator: "、")
            }
            var parts = [String]()
            if memory_write_rejected == true {
                parts.append("记忆未暂存")
            } else if let memory_write_count, memory_write_count > 0 {
                parts.append("申请写入 \(memory_write_count) 条记忆变更")
            }
            if let recalled, !recalled.isEmpty { parts.append("已提供 · " + names(recalled)) }
            if let applied, !applied.isEmpty { parts.append("主动采纳 · " + names(applied)) }
            else if applied != nil && recalled?.isEmpty == false { parts.append("未声明采纳") }
            if learning == "review" { parts.append("请求任务结束后复盘") }
            if learning == "skip" { parts.append("跳过本轮复盘") }
            return parts
        }
    }
    let changes, proposals, sources: [Entry]?
    let decisions: [Decision]?
    let memory_publish: String?

    var publicationLabel: String? {
        switch memory_publish {
        case "published": "前台记忆变更已发布"
        case "pending": "前台记忆变更待交付时发布"
        case "discarded": "前台记忆变更未通过最终核对，未发布"
        default: nil
        }
    }

    var empty: Bool {
        publicationLabel == nil && (changes ?? []).isEmpty && (proposals ?? []).isEmpty
            && (decisions ?? []).isEmpty && (sources ?? []).isEmpty
    }
}

enum Supervision {
    struct PolicyStatus: Decodable {
        let enabled, reflection: Bool
        let version: String
        let warning: String?

        var label: String {
            if version.isEmpty { return "当前数据目录未启用调度" }
            let status = !enabled ? "调度已关闭" : reflection ? "调度和空闲复盘已启用" : "调度已启用，空闲复盘已关闭"
            return status + " · 版本 " + version.prefix(8)
        }

        var issue: String? {
            guard let warning else { return nil }
            let fallback = version.isEmpty ? "没有可用的策略，已暂停调度。" : "正在沿用上次有效的策略。"
            return "个人策略读取失败，" + fallback + " " + warning
        }
    }

    static let labels = [
        "context_fallback": "保护性压缩",
        "executor_verification": "执行验收",
        "executor_stage": "阶段验收",
        "supervisor_merge": "合并隔离修改",
        "supervisor_workspace": "工作区管理",
        "supervisor_parallel_result": "并行分工结果",
        "supervisor_experiment": "策略对照实验",
        "supervisor_dialogue": "调度 Agent 对话",
        "supervisor_discussion": "调度 Agent 讨论",
        "supervisor_review_page": "分段复盘",
        "supervisor_decision": "调度决策",
        "supervisor_report": "执行反馈",
        "supervisor_review": "调度复核",
        "supervisor_assignment": "临时执行",
        "supervisor_reflection": "调度复盘",
    ]

    static let workspaceKinds = [
        "shared": "共享工作区", "project": "已绑定项目目录", "snapshot": "只读快照",
        "isolated": "独立工作区", "worktree": "Git 版本副本"
    ]

    static let workspaceOperations = [
        "list_workspaces": "列出工作区", "create_workspace": "创建工作区", "inspect_workspace": "查看工作区",
        "diff_workspace": "比较工作区", "refresh_workspace": "刷新工作区", "merge_workspace": "合并工作区",
        "release_workspace": "释放工作区"
    ]

    /// 只投影受控状态和计数。返回结果可能包含路径、临时标识及诊断信息。
    struct WorkspaceReceipt: Decodable {
        let status: String
        let kind: String?
        let files, skipped, staged, active, total: Int?
        let published: Bool?

        static func decode(_ text: String) -> Self? {
            try? JSONDecoder().decode(Self.self, from: Data(text.utf8))
        }

        var summary: String {
            switch status {
            case "rejected": return "本次工作区操作未执行。"
            case "unknown": return "合并结果不确定，请核对目标文件。"
            case "completed": break
            default: return "工作区结果待核对"
            }
            var parts = [String]()
            if let published { parts.append(published ? "已合并到共享工作区" : "已合并到独立工作区") }
            else if let kind = workspaceKinds[kind ?? ""] { parts.append(kind) }
            if let files { parts.append("\(files) 个文件") }
            if let total { parts.append("\(total) 个文件有差异") }
            if let skipped, skipped > 0 { parts.append("已跳过 \(skipped) 项") }
            if let staged, staged > 0 { parts.append("已暂存 \(staged) 个文件") }
            if let active, active > 0 { parts.append("\(active) 个执行 Agent 使用中") }
            return parts.isEmpty ? "工作区操作已完成" : parts.joined(separator: " · ")
        }
    }

    static let dialoguePhases = [
        "start": "接收任务", "steer": "处理补充要求", "resume": "恢复任务",
        "report": "汇总执行反馈", "delivery": "准备交付", "knowledge": "查阅调度经验",
    ]

    static let dialogueActions = [
        "reply": "回复用户", "execute": "交给执行 Agent", "parallel": "并行分工",
        "assign": "分配子任务", "review": "独立复核", "pause": "暂停",
        "adjust_resources": "调整资源或权限", "manage_knowledge": "管理调度经验",
        "remember_and_reply": "记录经验并答复",
    ]
    static let processActions = [
        "continue": "继续执行", "ask": "请求反馈", "redirect": "追加引导",
        "review": "独立复核", "pause": "暂停", "accept": "接受结果",
        "limit": "调整执行权限", "restore": "恢复主任务权限", "stop": "终止本轮",
        "assign": "创建临时执行上下文", "parallel": "并行分工",
        "verify": "阶段验收", "replace": "更换主线执行者",
    ]

    static let causes = [
        "finish": "执行收尾", "failures": "工具失败", "repeated_reads": "重复读取",
        "first_tools": "首次调用工具", "stalled": "执行停滞", "tools_changed": "工具切换",
        "review_report": "收到核查反馈", "model_unavailable": "执行模型暂不可用",
        "context_pressure": "预计输入达到上限", "context_overflow": "模型拒绝过长输入",
        "scheduled_steps": "达到约定步数", "scheduled_time": "达到约定时间",
        "discussion_due": "到达约定的讨论复查批次",
        "scheduled_event": "触发约定事件", "executor_report": "执行者主动反馈", "requested_report": "收到要求的反馈",
        "assignment_report": "收到临时执行反馈",
        "stage_report": "收到阶段验收结果", "budget": "达到用量目标",
    ]

    private struct Dialogue: Decodable {
        let action, model: String
        let executor_model: String?
    }

    private struct Decision: Decodable {
        struct Group: Decodable {
            struct Edit: Decodable {
                let replace, add, remove: [String]?
                var label: String {
                    if let replace { return replace.isEmpty ? "清空" : "指定 " + replace.joined(separator: "、") }
                    var parts = [String]()
                    if let add { parts.append("追加 " + add.joined(separator: "、")) }
                    if let remove { parts.append("撤回 " + remove.joined(separator: "、")) }
                    return parts.joined(separator: " · ")
                }
            }
            let tools, skills: Edit?
            var labels: [String] {
                [tools.map { "工具 · " + $0.label }, skills.map { "技能 · " + $0.label }].compactMap { $0 }
            }
        }
        struct Job: Decodable {
            let id, message: String
            let model, effort: String?
            let mode: PermissionMode
            let batches: Int
            let depends_on: [String]?
            let groups: Group?
            let materials: [Int]?
        }
        let groups: Group?
        let materials: [Int]?
        let jobs: [Job]?
        let parallelism: Int?
        struct Wake: Decodable {
            let steps, seconds: Int
            let event: String
        }
        let action, reason, message, expected: String
        let mode: PermissionMode?
        let batches: Int?
        let wake: Wake
        let resources: RunResources?
    }

    private struct Report: Decodable {
        let progress, evidence, next: String
        let blocked: Bool
    }

    struct ParallelResult: Decodable {
        struct Job: Decodable {
            let id, status: String
            var label: String {
                switch status {
                case "done": "已完成，无需合并"
                case "staged": "已暂存修改"
                case "merged": "已合并"
                case "obsolete": "已合并，结果已过期"
                case "conflict": "合并冲突"
                case "stale": "结果已过期"
                case "blocked": "受阻"
                case "failed": "失败"
                case "skipped": "已跳过"
                default: "状态未知"
                }
            }
        }
        let jobs: [Job]
        let uncertain: Bool

        var outcome: RunOutcome {
            let states = Set(jobs.map(\.status))
            if uncertain || states.isEmpty { return RunOutcome(label: "结果待核对", tone: .warning) }
            if states.contains("conflict") { return RunOutcome(label: "合并冲突", tone: .failure) }
            if states.contains("failed") { return RunOutcome(label: "分工失败", tone: .failure) }
            if states.contains("stale") || states.contains("obsolete") {
                return RunOutcome(label: "结果已过期", tone: .warning)
            }
            if states.contains("blocked") { return RunOutcome(label: "分工受阻", tone: .warning) }
            if states.contains("skipped") { return RunOutcome(label: "有分工跳过", tone: .warning) }
            if !states.isSubset(of: ["done", "merged", "staged"]) { return RunOutcome(label: "结果待核对", tone: .warning) }
            if states.contains("staged") { return RunOutcome(label: "有修改已暂存", tone: .neutral) }
            return RunOutcome(label: states.contains("merged") ? "已合并" : "无需合并", tone: .success)
        }

        var details: String {
            var lines = jobs.map { $0.id + " · " + $0.label }
            if uncertain { lines.insert("工作区结果不确定，请核对实际文件。", at: 0) }
            return lines.isEmpty ? "没有分工记录" : lines.joined(separator: "\n")
        }
    }

    static func summary(name: String, result: String) -> String? {
        switch name {
        case "supervisor_workspace":
            return WorkspaceReceipt.decode(result)?.summary ?? "工作区结果待核对"
        case "executor_verification", "executor_stage":
            return (try? JSONDecoder().decode(TaskSnapshot.Verification.self, from: Data(result.utf8)))?.details
        case "supervisor_parallel_result":
            return (try? JSONDecoder().decode(ParallelResult.self, from: Data(result.utf8)))?.details
        case "supervisor_dialogue":
            guard let dialogue = try? JSONDecoder().decode(Dialogue.self, from: Data(result.utf8)) else { return nil }
            var lines = [dialogueActions[dialogue.action] ?? "未识别的调度动作", "调度模型 · " + dialogue.model]
            if let model = dialogue.executor_model {
                let label = dialogue.action == "parallel" ? "默认执行模型" : "指定执行模型"
                lines.append(label + " · " + model)
            }
            return lines.joined(separator: "\n")
        case "supervisor_decision":
            guard let decision = try? JSONDecoder().decode(Decision.self, from: Data(result.utf8)) else { return nil }
            let event = ["auto": "自动", "finish": "收尾", "failure": "工具失败", "command": "执行命令", "write": "写入文件", "tools_changed": "工具切换"]
            var lines = [(processActions[decision.action] ?? decision.action) + " · " + decision.reason]
            if let mode = decision.mode { lines.append("分配上限 · " + mode.title) }
            if let batches = decision.batches { lines.append("工具预算 · 最多 \(batches) 批") }
            lines += decision.groups?.labels ?? []
            func materials(_ ids: [Int]?) -> String? {
                guard let ids, !ids.isEmpty else { return nil }
                return "交接记录 · " + ids.map(String.init).joined(separator: "、")
            }
            if let text = materials(decision.materials) { lines.append(text) }
            if let jobs = decision.jobs, !jobs.isEmpty {
                lines.append("\(jobs.count) 项分工 · 最多同时执行 \(min(jobs.count, decision.parallelism ?? jobs.count)) 项")
                for job in jobs {
                    let deps = (job.depends_on ?? []).joined(separator: "、")
                    var parts = [job.id, job.message, job.mode.title, "最多 \(job.batches) 批"]
                    if let model = job.model { parts.append("指定模型 " + model) }
                    if let effort = job.effort { parts.append("思考 " + effortName(effort)) }
                    if !deps.isEmpty { parts.append("依赖 " + deps) }
                    parts += job.groups?.labels ?? []
                    if let text = materials(job.materials) { parts.append(text) }
                    lines.append(parts.joined(separator: " · "))
                }
            }
            if let summary = decision.resources?.summary, !summary.isEmpty {
                lines.append("调度调整 · " + summary)
            }
            if !decision.message.isEmpty { lines.append("内容 · " + decision.message) }
            if !decision.expected.isEmpty { lines.append("预期 · " + decision.expected) }
            let wake = decision.wake
            if !["accept", "pause", "stop"].contains(decision.action) {
                var checks = [event[wake.event] ?? wake.event]
                if wake.steps > 0 { checks.append("\(wake.steps) 批工具调用后") }
                if wake.seconds > 0 { checks.append("\(wake.seconds) 秒后") }
                lines.append("下次唤醒 · " + checks.joined(separator: "、"))
            }
            return lines.joined(separator: "\n")
        case "supervisor_report", "supervisor_review", "supervisor_assignment":
            guard let report = try? JSONDecoder().decode(Report.self, from: Data(result.utf8)) else { return nil }
            var lines = [(report.blocked ? "受阻 · " : "进展 · ") + report.progress]
            if !report.evidence.isEmpty { lines.append("依据 · " + report.evidence) }
            if !report.next.isEmpty { lines.append("下一步 · " + report.next) }
            return lines.joined(separator: "\n")
        default: return nil
        }
    }
}

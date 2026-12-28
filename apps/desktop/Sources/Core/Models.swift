import Foundation

struct Agent: Codable, Identifiable {
    let id: Int, name: String, model: String
    var revision: Int?, instructions: String?, memory: String?
    var preferences: AssistantPreferences?
    var role: String?
    var has_workflow: Bool?
    var supportsFlow: Bool { preferences.map { $0.auto_split || !$0.workflow.isEmpty } ?? has_workflow ?? false }
    var localModel: String? {
        model.hasPrefix("omlx/") ? String(model.dropFirst("omlx/".count)) : nil
    }
    func usesCLI(_ route: String) -> Bool {
        model == route || model.hasPrefix(route + "/")
    }

    func modelLabel(in choices: [ModelChoice], override: String? = nil) -> String {
        let id = override ?? model
        guard id.hasPrefix("cli/") else { return id }
        return choices.first { $0.id == id }?.label ?? id
    }

    func displayName(in choices: [ModelChoice], override: String? = nil) -> String {
        let label = modelLabel(in: choices, override: override)
        if (override ?? model).hasPrefix("cli/") && label.hasPrefix(name + " · ") { return label }
        return name + " · " + ((override == nil ? localModel : nil) ?? label)
    }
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
    var parent_call_id: String?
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
    var warned: Bool?
    let count, ms: Int
    let notes: [String]
    let failures: [Attempt]
}

struct Message: Codable {
    let id: String
    var assistance: [AssistanceResult]?
    var retryable: Bool?
    var trace_id: Int?
    var timeline: [TimelineStep]?
    var review: TurnReview?
    var images: [String]?
    let role: String, content: String, agent_id: Int?
    let result: CommandResult?
    var status: String?
    var steering: String?
    var question_position: Int?
    var collaboration: Collaboration?

    private enum CodingKeys: String, CodingKey {
        case id, retryable, trace_id, timeline, review, images, role, content, agent_id
        case result, status, steering, question_position, collaboration, assistance
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        retryable = try values.decodeIfPresent(Bool.self, forKey: .retryable)
        trace_id = try values.decodeIfPresent(Int.self, forKey: .trace_id)
        assistance = try values.decodeIfPresent([AssistanceResult].self, forKey: .assistance)
        timeline = try values.decodeIfPresent([TimelineStep].self, forKey: .timeline)
        review = try values.decodeIfPresent(TurnReview.self, forKey: .review)
        images = try values.decodeIfPresent([String].self, forKey: .images)
        role = try values.decode(String.self, forKey: .role)
        content = try values.decode(String.self, forKey: .content)
        agent_id = try values.decodeIfPresent(Int.self, forKey: .agent_id)
        result = try values.decodeIfPresent(CommandResult.self, forKey: .result)
        status = try values.decodeIfPresent(String.self, forKey: .status)
        steering = try values.decodeIfPresent(String.self, forKey: .steering)
        question_position = try values.decodeIfPresent(Int.self, forKey: .question_position)
        collaboration = try values.decodeIfPresent(Collaboration.self, forKey: .collaboration)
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
        try values.encodeIfPresent(assistance, forKey: .assistance)
        try values.encodeIfPresent(timeline, forKey: .timeline)
        try values.encodeIfPresent(review, forKey: .review)
        try values.encodeIfPresent(images, forKey: .images)
        try values.encode(role, forKey: .role)
        try values.encode(content, forKey: .content)
        try values.encodeIfPresent(agent_id, forKey: .agent_id)
        try values.encodeIfPresent(result, forKey: .result)
        try values.encodeIfPresent(status, forKey: .status)
        try values.encodeIfPresent(steering, forKey: .steering)
        try values.encodeIfPresent(question_position, forKey: .question_position)
        try values.encodeIfPresent(collaboration, forKey: .collaboration)
    }
}
struct Collaboration: Codable, Equatable, Identifiable {
    let id: Int, status: String, total: Int, done: Int, temporary: Int
    var question: Bool?, unknown: Bool?, pausing: Bool?
    var revising: Bool?, reviewing_again: Bool?
    var changes: Bool?
    var message: String?, error: String?
    var live: Bool { status == "running" }
    var canRework: Bool {
        ["paused", "failed", "cancelled", "interrupted"].contains(status) && unknown != true
    }
    var title: String {
        if question == true && live { return "协作中 · 等待你的回答" }
        if pausing == true && live { return "将在下一步暂停" }
        if revising == true && live { return "按审查意见返工" }
        if reviewing_again == true && live { return "正在复审" }
        return ["succeeded":"协作完成", "failed":"协作未通过", "cancelled":"协作已停止",
                "paused":"协作已暂停", "interrupted":"协作已中断", "stopping":"正在停止"][status]
            ?? (done == total ? "正在核对结果" : "正在协作")
    }
}
struct ApprovalRequest: Codable, Identifiable, Equatable {
    enum Kind: String, Codable { case command, tool }
    let id: Int, kind: Kind, pending: Bool, once: Bool
    let rule: String?, temporary_role: String?, model: String?, agent_id: Int?
    let command: String?, directory: String?, isolated: Bool?, background: Bool?, target: String?
    let tool: String?, source: String?, arguments: String?

    var title: String {
        if kind == .tool {
            let origin = source == "mcp" ? "MCP" : "内置"
            return (pending ? "请求调用" : "正在调用") + " · " + origin + " · " + (tool ?? "")
        }
        if target != nil { return "请求外部执行" }
        if background == true { return "申请启动后台服务，回合结束后继续运行" }
        return pending ? "请求执行本地命令" : "正在执行本地命令"
    }

    var notice: String {
        if kind == .tool {
            return source == "mcp" ? "以下参数将发送给 MCP 服务。 " : "请核对本次调用的参数。 "
        }
        if target != nil { return "仅传输所列文件，远端命令可能访问目标主机和网络。 " }
        return isolated == true ? "隔离执行，限制文件范围并禁用网络。 " : "宿主命令可访问工作目录外的文件。 "
    }
}
struct Inference: Codable, Equatable {
    let model: String
    var effort = ""
}
func effortName(_ value: String) -> String {
    value.isEmpty ? "default" : value.lowercased()
}

/// 按模型目录的原始顺序显示档位。未声明的默认强度不占刻度，也不会被当成最低档。
struct EffortScale {
    let values: [String]
    let selected: String?

    init(_ model: ModelChoice?, effort: String = "") {
        let levels = (model?.efforts ?? []).filter { !["", "auto", "persistent"].contains($0) }
        values = levels
        let current = effort.isEmpty ? model?.default_effort : effort
        selected = current.flatMap { levels.contains($0) ? $0 : nil }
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
struct RunActivity: Codable, Equatable {
    let kind: String, name: String
}
struct PausedTurn: Codable {
    var loop_pause: Bool?
    var images: [String]?
    let id: Int, message: String, unknown: Bool
}
struct Turn: Codable, Identifiable, Equatable {
    var assistance: [AssistanceResult]?
    var images: [String]?
    let id: Int, agent_id: Int, status: String, message: String
    var workspace_id: Int?
    var workflow: Bool?
    var inference: Inference?
    var partial: String?
    var commentary: String?
    var activity: RunActivity?
    var pausing: Bool?
    var steering: [TurnGuidance]?
    var timeline: [TimelineStep]?
    var review: TurnReview?
    var running_model: String?
    var permission_mode: PermissionMode?
    var can_steer: Bool?
    var acceptsGuidance: Bool { status == "running" && can_steer == true }
    var command: ApprovalRequest?
    var collaboration: Collaboration?
}
struct Failure: Codable { var images: [String]?; let id: Int, message: String, error: String, agent_id: Int; var workspace_id: Int?; var workflow: Bool?; var inference: Inference? }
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
    var notifications: [SessionNotice]?
    var earlier: Int?
    var recovery: Collaboration?
    var paused: PausedTurn?
    var messages: [Message]
    let conversation: Chat
    var children: [Chat]?
    var progress: ProgressState

    // 每轮只列一次提问；引导、工具步骤和回答留在正文里。
    var questions: [TranscriptQuestion] {
        var items = messages.compactMap { message -> TranscriptQuestion? in
            guard message.role == "user", message.steering == nil, message.result == nil else { return nil }
            return TranscriptQuestion(id: message.transcriptID, text: message.content, position: message.question_position)
        }
        if progress.turns.isEmpty {
            if let paused { items.append(.init(id: .turn(paused.id), text: paused.message)) }
            if let recovery, let text = recovery.message { items.append(.init(id: .recovery(recovery.id), text: text)) }
        } else {
            items += progress.turns.map { .init(id: .turn($0.id), text: $0.message) }
        }
        return items
    }

    // 生成结束时后台只刷新最近一页。按重叠消息接回用户已展开的历史，避免跳转目标消失。
    mutating func retainEarlierPages(from previous: History) {
        guard conversation.id == previous.conversation.id, earlier != nil,
              let first = messages.first,
              let boundary = previous.messages.firstIndex(where: { $0.id == first.id }) else { return }
        messages.insert(contentsOf: previous.messages[..<boundary], at: 0)
        earlier = previous.earlier
    }
}

extension Message {
    var transcriptID: TranscriptQuestion.ID { .message(id) }
}

extension Turn {
    var transcriptID: TranscriptQuestion.ID { .turn(id) }
}

struct TranscriptQuestion: Identifiable {
    enum ID: Hashable { case message(String), turn(Int), recovery(Int) }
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
    var deleted_agent_names: [Int: String]?
}
struct Projects: Codable { let projects: [Project] }
struct Chats: Codable {
    let conversations: [Chat]
    var next: String?
}
struct Problem: LocalizedError, Codable {
    let error: String
    var errorDescription: String? { error }
}


struct ActivityList: Decodable { let tasks: [LiveTask] }
struct LiveTask: Decodable, Identifiable, Equatable {
    let id: Int, status: String, chat: Chat, agent_id: Int
    let kind: String?, name: String?, pending: Bool, stage: Int?
    let participants: [Int]
    let total: Int?, done: Int?, question: Bool?
}
struct RunHistory: Decodable {
    let runs: [SavedRun]
    var earlier_run: Int?
}
struct RunStats: Decodable {
    let count, calls, tokens, cached, input, output: Int
    let estimated, unknown, collaborative, replan, loop_pause: Bool
}
struct SavedRun: Decodable, Identifiable {
    var stats: RunStats?
    let id: Int
    let message: String
    let status: String
    var steps: [SavedStep]
    var detached: Bool?
    var has_proposals: Bool?
    var has_changes: Bool?
    let error: String?
}
struct ModelUsage: Decodable {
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
struct RunDetail: Decodable {
    struct Fields: Decodable {
        struct Policy: Decodable { let rule: String?; let action: String? }
        let effort: String?
        let input_bytes, omitted: Int?
        let attempt_errors: [RunAttempt]?
        let read_only: Bool?
        let parallel_count, group, stage: Int?
        let task, path, root, command, approval, scope, cwd, name: String?
        let policy: Policy?
    }
    let text: String
    let fields: Fields?

    init(from decoder: Decoder) throws {
        text = try decoder.singleValueContainer().decode(String.self)
        fields = try? JSONDecoder().decode(Fields.self, from: Data(text.utf8))
    }
}

struct StepResultPage: Decodable {
    let text: String
    let total: Int
    let next: Int?
}

struct SavedStep: Decodable {
    var step_id: Int?
    var worker_name: String?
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
    var default_effort: String? = nil
}

extension ModelChoice {
    // 只调整展示名，模型路由仍使用原始 ID。
    var menuName: String {
        let name = self.name.isEmpty ? label.components(separatedBy: " · ").first ?? label : self.name
        guard name.hasPrefix("GPT-"), let separator = name.lastIndex(of: "-"),
              separator > name.index(name.startIndex, offsetBy: 3) else { return name }
        return String(name[..<separator]) + " " + String(name[name.index(after: separator)...])
    }
    /// 「模型 · 来源」，用于模型选择和助手设置。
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
/// 设置接口同步提供的命令行助手元数据，界面不再硬编码 CLI 名称或登录命令。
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
struct AssistantPreferences: Codable, Equatable {
    var role = ""
    var effort = ""
    var history_turns = 0
    var summarize = false
    var project_notes = false
    var personal_notes = false
    var history_mode = "same"
    var context_kib = 0
    var git_worktrees = false
    var resolver: Int?
    var max_depth = 0
    var skill_mode = "auto"
    var skills = Set<String>()
    var teammates: Set<Int>?
    var allow_temporary = false
    var temporary_models = Set<String>()
    var workflow = [WorkflowStage]()
    var auto_split = false
    var verification = ""
    var preview_only = false
    var share_dialogue = false
}
struct WorkflowStage: Codable, Equatable, Identifiable {
    private enum CodingKeys: String, CodingKey { case agent_id, task, read_only, parallel, depends_on, workspace_id, temporary, check, context_only }
    let id = UUID()
    var agent_id: Int?
    var task: String
    var read_only: Bool
    var parallel: Bool?
    var depends_on: [Int]?
    var workspace_id: Int?
    var temporary: TemporaryRole?
    var check: OutputCheck?
    var context_only: Bool?
}
struct TemporaryRole: Codable, Equatable {
    var role = ""
    var skills = Set<String>()
    var model = ""
    var commands = false
    var mcp = false
    var ask_user = false
    var context_only = false
    var independent_review = false
}
// Hand-authored workflow templates may omit optional fields. Match the
// scheduler's defaults and never grant capabilities during import.
extension TemporaryRole {
    init(from decoder: Decoder) throws {
        let data = try decoder.container(keyedBy: CodingKeys.self)
        role = try data.decode(String.self, forKey: .role)
        skills = try data.decodeIfPresent(Set<String>.self, forKey: .skills) ?? []
        model = try data.decodeIfPresent(String.self, forKey: .model) ?? ""
        commands = try data.decodeIfPresent(Bool.self, forKey: .commands) ?? false
        mcp = try data.decodeIfPresent(Bool.self, forKey: .mcp) ?? false
        ask_user = try data.decodeIfPresent(Bool.self, forKey: .ask_user) ?? false
        context_only = try data.decodeIfPresent(Bool.self, forKey: .context_only) ?? false
        independent_review = try data.decodeIfPresent(Bool.self, forKey: .independent_review) ?? false
    }
}
// 模板会在客户端解码、编辑后重新提交。拒绝无法表达的字段，避免保存时静默丢掉约束。
private struct CheckField: CodingKey {
    let stringValue: String
    var intValue: Int? { nil }
    init(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { return nil }
}

private extension Decoder {
    func deliveryFields<Key: CodingKey>(_ type: Key.Type) throws -> KeyedDecodingContainer<Key> {
        let fields = try container(keyedBy: CheckField.self)
        if let unknown = fields.allKeys.first(where: { Key(stringValue: $0.stringValue) == nil }) {
            throw DecodingError.dataCorruptedError(forKey: unknown, in: fields,
                                                   debugDescription: "未知交付检查字段 \(unknown.stringValue)")
        }
        return try container(keyedBy: type)
    }
}

struct DeliveryRule: Codable, Equatable {
    enum Kind: String, Codable, CaseIterable {
        case file_exists, file_changed, non_empty, markdown_heading, text_length, json_object, pattern, command
        var label: String {
            switch self {
            case .file_exists: "文件存在"
            case .file_changed: "文件须有改动"
            case .non_empty: "内容非空"
            case .markdown_heading: "Markdown 一级标题"
            case .text_length: "文本长度"
            case .json_object: "JSON 对象"
            case .pattern: "正则匹配"
            case .command: "验证命令"
            }
        }
    }
    var kind: Kind
    var unit = "characters"
    var min = 0
    var max = 0
    var handoff_min = 0
    var skip_first_line = false
    var filter = ""
    var keys = [String]()
    var pattern = ""
}
extension DeliveryRule {
    private enum Key: CodingKey {
        case kind, unit, min, max, handoff_min, skip_first_line, filter, keys, pattern
    }
    init(from decoder: Decoder) throws {
        let data = try decoder.deliveryFields(Key.self)
        kind = try data.decode(Kind.self, forKey: .kind)
        let fields: Set<Key> = switch kind {
        case .text_length: [.kind, .unit, .min, .max, .handoff_min, .skip_first_line, .filter]
        case .json_object: [.kind, .keys]
        case .pattern: [.kind, .pattern]
        default: [.kind]
        }
        if let extra = data.allKeys.first(where: { !fields.contains($0) }) {
            throw DecodingError.dataCorruptedError(forKey: extra, in: data,
                                                   debugDescription: "\(kind.label)不支持字段 \(extra.stringValue)")
        }
        unit = try data.decodeIfPresent(String.self, forKey: .unit) ?? "characters"
        min = try data.decodeIfPresent(Int.self, forKey: .min) ?? 0
        max = try data.decodeIfPresent(Int.self, forKey: .max) ?? 0
        handoff_min = try data.decodeIfPresent(Int.self, forKey: .handoff_min) ?? 0
        skip_first_line = try data.decodeIfPresent(Bool.self, forKey: .skip_first_line) ?? false
        filter = try data.decodeIfPresent(String.self, forKey: .filter) ?? ""
        keys = try data.decodeIfPresent([String].self, forKey: .keys) ?? []
        pattern = try data.decodeIfPresent(String.self, forKey: .pattern) ?? ""
    }

    // 后端严格拒绝无关字段，切换规则后不发送旧表单的残留值。
    func encode(to encoder: Encoder) throws {
        var data = encoder.container(keyedBy: Key.self)
        try data.encode(kind, forKey: .kind)
        switch kind {
        case .text_length:
            try data.encode(unit, forKey: .unit)
            try data.encode(min, forKey: .min)
            try data.encode(max, forKey: .max)
            try data.encode(handoff_min, forKey: .handoff_min)
            try data.encode(skip_first_line, forKey: .skip_first_line)
            if unit == "characters" && !filter.isEmpty { try data.encode(filter, forKey: .filter) }
        case .json_object: try data.encode(keys, forKey: .keys)
        case .pattern: try data.encode(pattern, forKey: .pattern)
        default: break
        }
    }
}

struct OutputCheck: Codable, Equatable {
    var path = ""
    var validators = [DeliveryRule(kind: .non_empty)]
    var max_revisions = 1
    var review_revisions = 0
}
extension OutputCheck {
    init(from decoder: Decoder) throws {
        let data = try decoder.deliveryFields(CodingKeys.self)
        path = try data.decode(String.self, forKey: .path)
        if data.contains(.validators) {
            validators = try data.decode([DeliveryRule].self, forKey: .validators)
            guard (1...8).contains(validators.count) else {
                throw DecodingError.dataCorruptedError(forKey: .validators, in: data, debugDescription: "请设置 1–8 项交付检查")
            }
        }
        max_revisions = try data.decodeIfPresent(Int.self, forKey: .max_revisions) ?? 0
        review_revisions = try data.decodeIfPresent(Int.self, forKey: .review_revisions) ?? 0
    }
}
struct SkillInfo: Decodable, Identifiable {
    var id: String { name }
    var name: String
    var global: Bool { name.hasPrefix("global/") }
    let path: String, description: String
    var body: String?, version: String?, revision: String?, issue: String?, kind: String?
    var kindName: String { kind == "workflow" ? "流程" : kind == "role" ? "角色" : "技能" }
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
    var delegate_task = false
    var run_command = false
    var auto_directory_queries = false
    var computer_use = false
}
struct ModelChoices: Decodable { let models: [ModelChoice]; var warning: String? }

struct ExecutionSettings: Decodable {
    var rules: Rules
    var grants: [Grant]
    struct Rules: Codable, Equatable {
        var revision: Int
        var sandbox, child_commands, child_mcp: Bool
        var allow_commands: [String]
        var execution: String
        var transfer: [String]
    }
    struct Grant: Decodable, Identifiable {
        let id: Int, workspace_id: Int, directory: String, scope: String, command: String, expires_at: Int, isolated: Bool
    }
    static func scopeLabel(_ scope: String) -> String {
        ["task": "本任务", "workspace": "当前目录", "session": "会话", "once": "单次",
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

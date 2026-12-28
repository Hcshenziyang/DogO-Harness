import Foundation

/// 监听器只比较事件标识和状态。用户点「看这一轮」才会在本机提取最近一问一答。
struct CompanionScene: Equatable {
    enum Phase: Equatable { case away, ready, working, approval, failed, paused }
    var project: Int?
    var chat: Int?
    var last: String?
    var phase: Phase = .away
    var run: Int?
    var failure: Int?
    var attachments = false

    var subtitle: String {
        switch phase {
        case .away: "等 DogO 连接"
        case .working: "在陪你等结果"
        case .approval: "有操作等你确认"
        case .paused: "任务已暂停"
        case .failed: "这轮遇到了问题"
        case .ready: chat == nil ? "在你身边" : "陪你看这段对话"
        }
    }

    @MainActor static func read(_ store: Workspace) -> Self {
        var s = Self(project: store.project, chat: store.active?.id, phase: store.online ? .ready : .away)
        guard store.online else { return s }
        s.attachments = !store.draftFiles.isEmpty || !store.draftImages.isEmpty
        guard let id = s.chat, let history = store.history, history.conversation.id == id else { return s }
        s.last = history.messages.last { $0.role == "assistant" && $0.result == nil }?.id
        s.failure = history.progress.last_failure?.id
        if let current = history.progress.turns.first {
            s.phase = current.command?.pending == true ? .approval : .working
            s.run = current.id
        } else if history.paused != nil { s.phase = .paused }
        else if s.failure != nil { s.phase = .failed }
        return s
    }

    struct Cue: Equatable, Identifiable {
        enum Action { case review, plan, discuss, see, reflect }
        var id = UUID()
        let text: String
        let action: Action
        var button: String {
            switch action {
            case .review: "看这一轮"
            case .plan: "一起拆解"
            case .discuss: "聊聊"
            case .see: "知道了"
            case .reflect: "回想一下"
            }
        }
    }

    func proposal(after prior: Self, frequency: CompanionFrequency) -> Cue? {
        guard frequency != .muted, prior.phase != .away, phase != .away else { return nil }
        if chat == prior.chat, chat != nil {
            if phase == .approval && prior.phase != .approval {
                return Cue(text: "这一步在等你确认。要先看看它准备做什么吗？", action: .see)
            }
            if phase == .failed && failure != prior.failure {
                return Cue(text: "刚才那轮停住了。要一起看看它卡在哪儿吗？", action: .review)
            }
            if phase == .ready, let last, prior.last != last,
               prior.phase == .working || prior.phase == .approval || prior.last != nil {
                return Cue(text: "这一轮有结果啦。要我帮你找找还有什么没落地吗？", action: .review)
            }
        }
        guard frequency == .normal, phase == .ready else { return nil }
        if project != nil && project != prior.project {
            return Cue(text: "换到另一个项目啦。今天最想先推完哪一件事？", action: .plan)
        }
        if chat == nil && prior.chat != nil {
            return Cue(text: "新的一页。想直接开工，还是先和我捋捋想法？", action: .plan)
        }
        if attachments && !prior.attachments {
            return Cue(text: "看到你加了附件。需要我帮你想个更明确的提问方式吗？", action: .plan)
        }
        return nil
    }

    static func excerpt(_ history: History) -> String? {
        if let failure = history.progress.last_failure {
            return "本轮问题：\(failure.message.prefix(700))\n运行未完成：\(failure.error.prefix(450))"
        }
        let visible = history.messages.filter {
            ($0.role == "user" || $0.role == "assistant") && $0.result == nil && $0.steering == nil
        }
        guard let end = visible.indices.last, visible[end].role == "assistant",
              let start = visible[..<end].lastIndex(where: { $0.role == "user" }) else { return nil }
        let text = visible[end].content
        let answer = text.count > 2600 ? "\(text.prefix(1500))\n…[中间省略]…\n\(text.suffix(1100))" : text
        return "本轮问题：\(visible[start].content.prefix(800))\n助手答复：\(answer)"
    }
}

/// 只有点击确认才提交一次普通回合。用独立请求，不借用或清空主输入框、附件、协作邀请。
struct CompanionHandoff: Identifiable {
    let id = UUID()
    let source: Int?
    let project: Int?
    let workspace: Int?
    var agent: Int
    var text: String
    var fresh: Bool
    var manual = false
    var created: Chat?

    @MainActor init(_ store: Workspace, text: String) {
        source = store.active?.id
        project = store.project
        workspace = store.selectedSpace
        agent = store.receiver?.id ?? store.agent
        self.text = text
        fresh = source == nil || store.active?.archived == true || store.history?.progress.turns.isEmpty == false
    }

    @MainActor func matches(_ store: Workspace) -> Bool {
        store.online && !store.sending && !store.managingData && !store.loading && !store.loadingSpaces && !store.needsSpace &&
            store.active?.id == source && store.project == project && store.selectedSpace == workspace &&
            store.agents.contains { $0.id == agent } &&
            (fresh || (source != nil && store.active?.archived != true && store.history?.progress.turns.isEmpty == true))
    }

    @MainActor func allowsManual(_ store: Workspace) -> Bool {
        store.permissionMode != .readOnly && store.permissions.mode(for: agent) != .readOnly
    }

    @MainActor func targetModel(_ store: Workspace) -> String {
        if store.receiver?.id == agent, let value = store.inference { return value.model }
        return store.agents.first { $0.id == agent }?.model ?? ""
    }

    struct Receipt: Decodable { let run_id: Int }

    @MainActor mutating func deliver(_ store: Workspace) async throws -> (Chat, Int) {
        let body = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let model = targetModel(store)
        guard !body.isEmpty, body.utf8.count <= 64 * 1024 else { throw Problem(error: "请填写有效的任务，最多 64 KB。") }
        guard matches(store), !model.isEmpty, !manual || allowsManual(store) else {
            throw Problem(error: "会话、目标或权限已变化，请重新选择。")
        }
        let target: Chat
        if fresh {
            if let created { target = created }
            else {
                var args: [String: Any] = ["agent_id": agent]
                if let project { args["project_id"] = project }
                target = try await store.api.read("conversations", "POST", args)
                created = target
            }
        } else if let active = store.active { target = active }
        else { throw Problem(error: "原会话已关闭") }
        try Task.checkCancellation()
        guard matches(store), model == targetModel(store), !manual || allowsManual(store), target.project_id == project else {
            throw Problem(error: "工作位置已变化，没有发送。")
        }
        var request: [String: Any] = ["agent_id": agent, "message": body, "request_id": id.uuidString,
                                      "permission_mode": (manual ? PermissionMode.manual : .readOnly).rawValue]
        if store.receiver?.id == agent, let inference = store.inference {
            request["inference"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(inference))
        }
        if let workspace { request["workspace_id"] = workspace }
        let receipt: Receipt = try await store.api.read("conversations/\(target.id)/turns", "POST", request)
        if store.active?.id == source && store.project == project && !store.sending {
            if fresh { store.select(target) }
            else { store.watch(target.id) }
        }
        await store.refreshList()
        return (target, receipt.run_id)
    }
}

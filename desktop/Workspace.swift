import Foundation
import Combine

@MainActor
final class Workspace: ObservableObject {
    @Published var agents = [Agent]()
    @Published var projects = [Project]()
    @Published var chats = [Chat]()
    @Published var search = ""
    @Published var agent = 0
    @Published var recipient: Int?
    @Published var project: Int?
    @Published var spaces = [FileWorkspace]()
    @Published var selectedSpace: Int? {
        didSet {
            if oldValue != selectedSpace { skills = [] }
            if selectedSpace != nil { missingSpace = false }
        }
    }
    @Published var missingSpace = false
    @Published var loadingSpaces = false
    @Published var useWorkflow = false
    @Published var inference: Inference?
    @Published var models = [ModelChoice]()
    @Published var skills = [SkillInfo]()
    @Published var skillIssue: String?
    @Published var receiverTools: AssistantTools?
    @Published var receiverProfile: Agent?
    var usableSkills: [SkillInfo] {
        guard receiverProfile?.id == receiver?.id, receiverTools?.read_file == true,
              let prefs = receiverProfile?.preferences, prefs.skill_mode != "off" else { return [] }
        return skills.filter { prefs.skill_mode == "auto" || prefs.skills.contains($0.name) }
    }
    var workflowAvailable: Bool {
        receiverProfile?.id == receiver?.id && receiverTools?.delegate_task == true && receiverProfile?.supportsFlow == true
    }
    var receiver: Agent? { agents.first { $0.id == (recipient ?? agent) } }
    var spaceLabel: String {
        guard let space = spaces.first(where: { $0.id == selectedSpace }) else { return missingSpace ? "请重新选目录" : "选择工作目录" }
        let url = URL(fileURLWithPath: space.root)
        if spaces.filter({ URL(fileURLWithPath: $0.root).lastPathComponent == url.lastPathComponent }).count > 1 {
            return space.root
        }
        return url.lastPathComponent
    }
    @Published var active: Chat?
    @Published var history: History?
    @Published var draft = ""
    @Published var issue: String?
    @Published var online = false
    @Published var connecting = false
    @Published var sending = false
    @Published var loading = false
    @Published var deciding: Int?
    @Published var api: API
    let service: LocalService
    private var watcher: Task<Void, Never>?
    private var monitor: Task<Void, Never>?
    @Published var tasks = [LiveTask]()

    func activityLabel(_ task: LiveTask) -> String {
        let actorID = task.participants.first ?? task.agent_id
        let agent = agents.first { $0.id == actorID }?.name ?? "助手"
        if task.status == "queued" { return agent + " · 排队中" }
        if task.pending { return agent + " · 等待审批" }
        if task.participants.count > 1 {
            let names = task.participants.map { id in agents.first { $0.id == id }?.name ?? "助手" }
            return "并行 · " + names.joined(separator: " + ")
        }
        if task.name == "plan_tasks" { return agent + " · 拆分任务" }
        if task.name == "merge_group" { return agent + " · 合并副本" }
        if task.name == "publish_files" { return agent + " · 写回项目" }
        let stage = task.stage.map { "第 \($0) 步 · " } ?? ""
        let action = task.kind == "tool" && task.agent_id == actorID && task.name != "workflow_stage" ? task.name ?? "执行工具" : "正在处理"
        return stage + agent + " · " + action
    }

    private func monitorTasks() {
        monitor?.cancel()
        monitor = Task {
            do {
                repeat {
                    let list: ActivityList = try await api.read("activity")
                    try Task.checkCancellation()
                    tasks = list.tasks
                    if tasks.isEmpty { break }
                    try await Task.sleep(for: .milliseconds(650))
                } while !Task.isCancelled
            } catch { if !Task.isCancelled { report(error) } }
        }
    }
    private struct Draft {
        var text: String
        var recipient: Int?
        var space: Int?
        var missing: Bool
        var workflow: Bool
        var inference: Inference?
    }
    private var drafts = [String: Draft]()
    private var seen = [Int: Int]()
    private var listVersion = 0
    private var spaceVersion = 0
    private var fetchingSpaces: Task<Void, Never>?

    init(api: API = API(), root: URL = Bundle.main.bundleURL.deletingLastPathComponent()) {
        self.api = api
        service = LocalService(root: root)
    }

    var selected: Agent? { agents.first { $0.id == agent } }
    var folder: Project? { projects.first { $0.id == project } }
    var canSend: Bool {
        online && !sending && !loading && !loadingSpaces && !missingSpace && (!useWorkflow || workflowAvailable) && !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
    private var key: String {
        active.map { "chat-\($0.id)" } ?? "new-\(agent)-\(project ?? 0)"
    }

    func report(_ error: Error) {
        if api.pipe?.running == false { online = false }
        issue = error.localizedDescription
    }

    func connect() async {
        guard !connecting else { return }
        connecting = true
        defer { connecting = false }
        do {
            if api.pipe?.running != true {
                api.pipe = try service.connect()
            }
            let index: Agents = try await api.read("agents")
            let folders: Projects = try await api.read("projects")
            agents = index.agents
            projects = folders.projects
            if selected == nil { agent = index.default_agent_id }
            online = true
            issue = nil
            await refreshModels()
            await refreshSpaces()
            await refreshList()
            monitorTasks()
            if let active { watch(active.id) }
        } catch { online = false; report(error) }
    }

    func refreshModels() async {
        do {
            let choices: ModelChoices = try await api.read("models")
            models = choices.models
        } catch { report(error) }
    }

    func refreshSpaces() async {
        guard let id = project else { loadingSpaces = false; return }
        spaceVersion += 1
        let version = spaceVersion
        loadingSpaces = true
        defer { if project == id && version == spaceVersion { loadingSpaces = false } }
        do {
            let result: ProjectSpaces = try await api.read("projects/\(id)/workspaces")
            guard project == id && version == spaceVersion else { return }
            spaces = result.workspaces
            if !spaces.contains(where: { $0.id == selectedSpace }) {
                if selectedSpace != nil { missingSpace = true }
                selectedSpace = !missingSpace && spaces.count == 1 ? spaces[0].id : nil
            }
        } catch { if project == id && version == spaceVersion { missingSpace = true; report(error) } }
    }

    func saveAgent(id: Int?, revision: Int?, name: String, model: String, instructions: String, memory: String,
                   preferences: AssistantPreferences, tools: AssistantTools) async throws -> Agent {
        let encoder = JSONEncoder()
        var body: [String: Any] = ["name": name, "model": model, "instructions": instructions, "memory": memory]
        body["preferences"] = try JSONSerialization.jsonObject(with: encoder.encode(preferences))
        body["tools"] = try JSONSerialization.jsonObject(with: encoder.encode(tools))
        if let revision { body["revision"] = revision }
        let saved: Agent = try await api.read(id.map { "agents/\($0)" } ?? "agents", id == nil ? "POST" : "PUT", body)
        if let index = agents.firstIndex(where: { $0.id == saved.id }) { agents[index] = saved }
        else { agents.append(saved) }
        if saved.id == receiver?.id { await refreshReceiver() }
        return saved
    }

    func refreshReceiver() async {
        guard let id = receiver?.id, online else { return }
        do {
            let profile: Agent = try await api.read("agents/\(id)")
            let tools: AssistantTools = try await api.read("agents/\(id)/tools")
            guard receiver?.id == id, !Task.isCancelled else { return }
            receiverProfile = profile
            receiverTools = tools
            if !workflowAvailable && useWorkflow {
                issue = "该助手的协作流程已停用，请重新配置或关闭协作流程。"
            }
        } catch { if receiver?.id == id && !Task.isCancelled { report(error) } }
    }

    func refreshSkills() async {
        let folder = project, space = selectedSpace
        skills = []
        skillIssue = nil
        guard let folder, let space else { return }
        do {
            let catalog: SkillCatalog = try await api.read("projects/\(folder)/workspaces/\(space)/skills")
            if project == folder && space == selectedSpace { skills = catalog.skills }
        } catch {
            if project == folder && space == selectedSpace { skillIssue = error.localizedDescription }
        }
    }

    func refreshList() async {
        guard online else { return }
        listVersion += 1
        let version = listVersion
        let filter = project.map { "project_id=\($0)" } ?? "agent_id=\(agent)"
        do {
            let query = search.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? ""
            let result: Chats = try await api.read("conversations?" + filter + "&search=" + query)
            if listVersion == version { chats = result.conversations }
        } catch { if version == listVersion { report(error) } }
    }

    func select(_ chat: Chat?, agent next: Int? = nil, project folderID: Int? = nil) {
        guard !sending else { return }
        drafts[key] = Draft(text: draft, recipient: recipient, space: selectedSpace, missing: missingSpace, workflow: useWorkflow, inference: inference)
        watcher?.cancel()
        history = nil
        active = chat
        loading = chat != nil
        let previous = (agent, project)
        agent = chat?.default_agent_id ?? next ?? agent
        project = chat == nil ? folderID : chat?.project_id
        spaceVersion += 1
        fetchingSpaces?.cancel()
        fetchingSpaces = nil
        if previous.1 != project { spaces = [] }
        let saved = drafts[key]
        draft = saved?.text ?? ""
        recipient = saved?.recipient
        useWorkflow = saved?.workflow ?? false
        inference = saved?.inference
        selectedSpace = saved?.space
        missingSpace = saved?.missing ?? false
        if project != nil {
            loadingSpaces = true
            fetchingSpaces = Task {
                if !Task.isCancelled { await refreshSpaces() }
            }
        } else { loadingSpaces = false }
        if online { issue = nil }
        if previous != (agent, project) {
            listVersion += 1
            chats = []
            Task { await refreshList() }
        }
        if let chat { watch(chat.id) }
    }

    func watch(_ id: Int) {
        watcher?.cancel()
        watcher = Task {
            do {
                while !Task.isCancelled {
                    let snapshot: History = try await api.read("conversations/\(id)/messages")
                    guard !Task.isCancelled, active?.id == id else { return }
                    active = snapshot.conversation
                    agent = snapshot.conversation.default_agent_id
                    history = snapshot
                    loading = false
                    if let failure = snapshot.progress.last_failure, seen[id] != failure.id {
                        seen[id] = failure.id
                        issue = failure.error
                        if draft.isEmpty {
                            draft = failure.message
                            recipient = failure.agent_id
                            useWorkflow = failure.workflow ?? false
                            inference = failure.inference
                            selectedSpace = failure.workspace_id
                            missingSpace = failure.workspace_id != nil && !spaces.contains { $0.id == failure.workspace_id }
                        }
                    }
                    if snapshot.progress.turns.isEmpty {
                        await refreshList()
                        return
                    }
                    // 生成期间只请求进度，结束时再读取已提交的会话快照。
                    while !Task.isCancelled {
                        try await Task.sleep(for: .milliseconds(120))
                        let state: ProgressState = try await api.read("conversations/\(id)/progress")
                        guard !Task.isCancelled, active?.id == id else { return }
                        if state.turns.map(\.id) != snapshot.progress.turns.map(\.id)
                            || state.last_failure?.id != snapshot.progress.last_failure?.id { break }
                        if history?.progress.turns != state.turns { history?.progress = state }
                    }
                }
            } catch {
                if !Task.isCancelled { loading = false; report(error) }
            }
        }
    }

    func insertText(_ url: URL) throws {
        let values = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey])
        guard values.isRegularFile == true, values.isSymbolicLink != true, (values.fileSize ?? Int.max) <= 40 * 1024 else {
            throw Problem(error: "请选择不超过 40 KiB 的普通文本文件。较大文件可通过项目工具按行读取。")
        }
        let data = try Data(contentsOf: url)
        guard let text = String(data: data, encoding: .utf8), !data.contains(0) else {
            throw Problem(error: "只能插入 UTF-8 文本文件")
        }
        let fence = String(repeating: "\u{60}", count: max(3, (text.split(whereSeparator: { $0 != "\u{60}" }).map(\.count).max() ?? 0) + 1))
        let content = draft + "\n\n文件 " + url.lastPathComponent + "\n" + fence + "\n" + text + "\n" + fence + "\n"
        let encoded = try JSONEncoder().encode(content)
        guard encoded.count < 62 * 1024 else { throw Problem(error: "文件与草稿合计过长，请分段插入。") }
        draft = content
    }

    func submit() async {
        let original = key
        if loadingSpaces { await fetchingSpaces?.value }
        guard key == original, canSend else { return }
        let text = draft
        sending = true
        issue = nil
        defer { sending = false }
        do {
            if active == nil {
                var body: [String: Any] = ["agent_id": agent]
                if let project { body["project_id"] = project }
                let created: Chat = try await api.read("conversations", "POST", body)
                drafts[key] = nil
                active = created
                chats.insert(created, at: 0)
            }
            guard let id = active?.id else { return }
            var body: [String: Any] = ["message": text]
            if let selectedSpace { body["workspace_id"] = selectedSpace }
            if let recipient { body["agent_id"] = recipient }
            if useWorkflow { body["workflow"] = true }
            if let inference { body["inference"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(inference)) }
            _ = try await api.request("conversations/\(id)/turns", "POST", body)
            monitorTasks()
            draft = ""
            recipient = nil
            useWorkflow = false
            inference = nil
            loading = true
            watch(id)
        } catch { report(error) }
    }

    func decide(_ turn: Turn, allow: Bool) async {
        guard let id = active?.id, let command = turn.command, command.pending,
              history?.progress.turns.first == turn, deciding == nil else { return }
        deciding = command.id
        defer { deciding = nil }
        do {
            _ = try await api.request("conversations/\(id)/turns/\(turn.id)/commands/\(command.id)",
                                      "POST", ["allow": allow])
            if active?.id == id, history?.progress.turns.first == turn {
                history?.progress.turns[0].command = nil
            }
        } catch { if active?.id == id { report(error) } }
    }

    func stop(_ turn: Turn) async {
        guard let id = active?.id else { return }
        do {
            _ = try await api.request("conversations/\(id)/turns/\(turn.id)", "DELETE")
            if active?.id == id { watch(id) }
        } catch { report(error) }
    }

    func change(_ chat: Chat, _ body: [String: Any]?) async {
        do {
            if let body {
                let updated: Chat = try await api.read("conversations/\(chat.id)", "PATCH", body)
                if active?.id == chat.id { active = updated; agent = updated.default_agent_id }
            } else {
                _ = try await api.request("conversations/\(chat.id)", "DELETE")
                if active?.id == chat.id { select(nil, project: project) }
            }
            await refreshList()
        } catch { report(error) }
    }
}

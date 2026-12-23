import Foundation
import Combine

@MainActor
final class Workspace: ObservableObject {
    @Published var agents = [Agent]()
    @Published var defaultAgent = 0
    @Published private var deletedAgentNames = [Int: String]()
    @Published var projects = [Project]()
    // 一次获取所有顶层会话，按项目分组。nil 分组始终只包含普通会话。
    @Published private(set) var sidebarChats = [Int?: [Chat]]()
    var chats: [Chat] { sidebarChats[project] ?? [] }
    @Published var expandedProjects = Set<Int>()
    func revealProject(_ id: Int?) {
        if let id { expandedProjects.insert(id) }
    }
    @Published var showingArchive = false
    @Published var search = ""
    @Published var agent = 0
    @Published var recipient: Int? {
        didSet { if oldValue != recipient { shareImagesWith = nil } }
    }
    @Published var project: Int?
    @Published var spaces = [FileWorkspace]()
    // 草稿只记录显式选择，以便下次打开时跟随最新的项目默认目录。
    private var followsDefault = true
    private var draftSpace: Int? { followsDefault ? nil : selectedSpace }
    @Published var selectedSpace: Int? {
        didSet {
            followsDefault = selectedSpace == nil
            if oldValue != selectedSpace { skills = []; shareImagesWith = nil }
            if selectedSpace != nil { missingSpace = false }
        }
    }
    @Published var missingSpace = false
    var needsSpace: Bool { missingSpace || (project != nil && spaces.count > 1 && selectedSpace == nil) }
    @Published var loadingSpaces = false
    @Published var useWorkflow = false
    let permissions: PermissionSettings
    private var permissionChanges: AnyCancellable?
    @Published private var draftMode: PermissionMode?
    var conversationMode: PermissionMode? {
        get {
            if let active { return permissions.conversations[active.id] }
            return draftMode
        }
        set {
            if let active { permissions.conversations[active.id] = newValue }
            else { draftMode = newValue }
        }
    }
    var permissionMode: PermissionMode {
        conversationMode ?? permissions.mode(for: recipient ?? agent)
    }
    @Published var inference: Inference? {
        didSet { if oldValue?.model != inference?.model { shareImagesWith = nil } }
    }
    @Published var models = [ModelChoice]()
    private var effortPreferenceKey: String { "DogO.efforts." + service.root.standardizedFileURL.path }
    func rememberEffort(_ effort: String, for model: String) {
        var values = UserDefaults.standard.dictionary(forKey: effortPreferenceKey) as? [String: String] ?? [:]
        values[model] = effort
        UserDefaults.standard.set(values, forKey: effortPreferenceKey)
    }
    func rememberedEffort(for model: ModelChoice) -> String {
        let values = UserDefaults.standard.dictionary(forKey: effortPreferenceKey) as? [String: String] ?? [:]
        guard let effort = values[model.id], model.efforts.contains(effort) else { return "" }
        return effort
    }
    @Published var skills = [SkillInfo]()
    @Published var skillIssue: String?
    @Published var receiverTools: AssistantTools?
    @Published var receiverProfile: Agent?
    var usableSkills: [SkillInfo] {
        guard receiverProfile?.id == receiver?.id, receiverTools?.read_file == true,
              let prefs = receiverProfile?.preferences, prefs.skill_mode != "off" else { return [] }
        let collaboration = ClientFeatures.isVisible(.collaboration)
        let bound = skills.filter { $0.issue == nil && (collaboration || $0.kind != "workflow")
            && ((prefs.skill_mode == "auto" && !$0.global) || prefs.skills.contains($0.name)) }
        // 与后端保持一致，缺少授权的间接依赖也会令技能不可用。
        var available = Set<String>()
        for _ in bound.indices {
            let before = available.count
            for skill in bound where skill.dependencies.isSubset(of: available) {
                available.insert(skill.name)
            }
            if available.count == before { break }
        }
        return bound.filter { available.contains($0.name) }
    }
    var workflowAvailable: Bool {
        guard ClientFeatures.isVisible(.collaboration) else { return false }
        return receiverProfile?.id == receiver?.id && receiverTools?.delegate_task == true && receiverProfile?.supportsFlow == true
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
    @Published var active: Chat? {
        didSet {
            if let active, active.archived != true, oldValue?.id != active.id || oldValue?.project_id != active.project_id {
                UserDefaults.standard.set(active.id, forKey: preference("recent", active.project_id))
            }
        }
    }
    @Published var history: History?
    @Published var draft = ""
    @Published var loadingImages = false
    @Published var draftImages = [Data]() { didSet { saveSoon() } }
    @Published var shareImagesWith: String?
    var selectedModel: String? { inference?.model ?? receiver?.model }
    var imageMode: String? {
        models.first { $0.id == selectedModel }?.image_mode
    }
    @Published var draftFiles = [TextAttachment]() { didSet { saveSoon() } }
    var draftEmpty: Bool { draft.isEmpty && draftImages.isEmpty && draftFiles.isEmpty }
    var composedMessage: String { draft + draftFiles.map(\.content).joined() }
    private var hasInput: Bool {
        !draftImages.isEmpty || !draftFiles.isEmpty || !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
    @Published var issue: String?
    @Published var online = false
    @Published var connecting = false
    @Published var sending = false
    private func finishSubmission() {
        sending = false
        let action = pendingSelection
        pendingSelection = nil
        action?()
    }
    @Published var loading = false
    @Published var deciding: Int?
    @Published var api: API
    let service: LocalService
    private var watcher: Task<Void, Never>?
    private var monitor: Task<Void, Never>?
    @Published var tasks = [LiveTask]()
    @Published var legacySendConfirmation = false
    private var legacyCollaboration = false

    func activityLabel(_ task: LiveTask) -> String {
        let actorID = task.participants.first ?? task.agent_id
        let agent = agents.first { $0.id == actorID }?.name ?? "助手"
        if task.status == "queued" { return agent + " · 排队中" }
        if task.pending { return "等待审批" }
        if task.question == true { return "等待你的回答" }
        if let total = task.total, let done = task.done, total > 0 {
            return done == total ? "核对结果中" : "正在协作 · \(done)/\(total)"
        }
        if task.participants.count > 1 {
            let names = task.participants.map { id in agents.first { $0.id == id }?.name ?? "助手" }
            return "并行 · " + names.joined(separator: " + ")
        }
        if task.name == "plan_tasks" { return agent + " · 拆分任务" }
        if task.name == "merge_group" { return agent + " · 合并副本" }
        if task.name == "publish_files" { return agent + " · 写回工作目录" }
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
    private var events:Task<Void,Never>?
    private func listen() {
        events?.cancel()
        events=Task { [weak self] in
            for await note in NotificationCenter.default.notifications(named:.harnessProgress) {
                guard let self,!Task.isCancelled else { break }
                if let id=note.object as? Int { await self.receiveEvent(id) }
            }
        }
    }
    private var receivingEvent=false
    func receiveEvent(_ chat:Int) async {
        guard !receivingEvent, online, !connecting else { return }
        receivingEvent=true
        defer { receivingEvent=false }
        do {
            let activity:ActivityList=try await api.read("activity")
            tasks=activity.tasks
            guard active?.id==chat,!loading else { return }
            let progress:ProgressState=try await api.read("conversations/\(chat)/progress")
            guard active?.id==chat,!loading else { return }
            if !progress.turns.isEmpty && history?.progress.turns.map(\.id)==progress.turns.map(\.id) {
                if history?.progress.turns != progress.turns { history?.progress=progress }
            } else { watch(chat) }
        } catch { report(error) }
    }
    func maintainConnection() async {
        var delay=1
        while !Task.isCancelled {
            do { try await Task.sleep(for:.seconds(delay)) } catch { break }
            if api.pipe?.running != true && !connecting {
                online=false
                await connect()
                delay=online ? 1 : min(delay*2,30)
            }
        }
    }
    func closeWindow() {
        if let stateURL { Self.openWindows.remove(stateURL) }
        watcher?.cancel()
        monitor?.cancel()
        pendingSave?.cancel()
        events?.cancel()
        persist()
    }
    private struct Draft: Codable {
        var text: String
        var files: [TextAttachment]?
        var images: [Data]?
        var recipient: Int?
        var projectID: Int?
        var space: Int?
        var missing: Bool
        var workflow: Bool
        var inference: Inference?
        var legacyWorkflow: Bool?
        var workflowSelection: Bool?
    }
    private var drafts = [String: Draft]()
    private var admissions: [Int: (payload: Data, id: String)] = [:]
    private var seen = [Int: Int]()
    private var listVersion = 0
    private var appliedListVersion = 0
    private var spaceVersion = 0
    private var fetchingSpaces: Task<Void, Never>?

    private struct WindowState: Codable {
        let agent: Int, project: Int?, chat: Int?
        let drafts: [String: Draft]
        let requests: [Int: RequestID]
        var expandedProjects: Set<Int>?
    }
    private struct RequestID: Codable { let payload: Data; let id: String }
    // 所有窗口共用同一个服务。恢复期间停止旧窗口落盘和自动重连。
    private static var openWindows = Set<URL>()
    private static var restoringData = false
    @Published var managingData = false
    private var stateURL: URL?
    private var restoring = false
    private var savedOnce = false
    private var pendingSave: Task<Void,Never>?

    func enableRestore(_ window: String) {
        guard stateURL == nil, window == "main" || UUID(uuidString: window) != nil else { return }
        stateURL = service.root.appendingPathComponent("window-\(window).json")
        if let stateURL { Self.openWindows.insert(stateURL) }
    }
    func saveSoon() {
        guard stateURL != nil, online, !restoring else { return }
        pendingSave?.cancel()
        pendingSave = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(220))
            if !Task.isCancelled { self?.persist() }
        }
    }
    func persist() {
        guard !Self.restoringData, let url = stateURL, agent != 0, !restoring else { return }
        do { try writeWindow(to: url) }
        catch { if issue == nil { issue = "草稿未保存。" + error.localizedDescription } }
    }

    private func writeWindow(to url: URL) throws {
        var all = drafts
        all[key] = Draft(text: draft, files: draftFiles.isEmpty ? nil : draftFiles, images: draftImages.isEmpty ? nil : draftImages, recipient: recipient, projectID: project, space: draftSpace, missing: missingSpace,
                         workflow: false, inference: inference, legacyWorkflow: legacyCollaboration ? true : nil,
                         workflowSelection: useWorkflow ? true : nil)
        let state = WindowState(agent: agent,project: project,chat:active?.id,drafts: all,
                                requests: admissions.mapValues { RequestID(payload:$0.payload,id:$0.id) },
                                expandedProjects: expandedProjects)
        let data = try JSONEncoder().encode(state)
        try data.write(to: url, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
    }
    func manageData(in folder: URL, restore: Bool) async throws -> URL {
        struct Receipt: Decodable { let directory: String }
        guard online, !sending, !managingData, !Self.restoringData else {
            throw Problem(error: "请等待本地服务就绪。")
        }
        guard Self.openWindows.count <= 1 else { throw Problem(error: "请先关闭其他 DogO 窗口。") }
        guard let stateURL, agent != 0, !restoring else { throw Problem(error: "窗口草稿尚未就绪。") }
        pendingSave?.cancel()
        try writeWindow(to: stateURL)
        managingData = true
        Self.restoringData = restore
        do {
            let action = restore ? "restore" : "backup"
            let result: Receipt = try await api.read("local-data/\(action)", "POST",
                                                     ["directory": folder.path, "confirm": restore])
            if !restore { managingData = false }
            return URL(fileURLWithPath: result.directory, isDirectory: true)
        } catch {
            Self.restoringData = false
            managingData = false
            throw error
        }
    }

    private func restore() async {
        guard !savedOnce, let url = stateURL else { return }
        savedOnce = true
        guard FileManager.default.fileExists(atPath: url.path) else { return }
        restoring = true
        defer { restoring = false }
        do {
            let state = try JSONDecoder().decode(WindowState.self,from:Data(contentsOf:url))
            drafts = state.drafts
            admissions = state.requests.mapValues { ($0.payload,$0.id) }
            if agents.contains(where: { $0.id == state.agent }) { agent = state.agent }
            if projects.contains(where: { $0.id == state.project }) { project = state.project }
            if let id = state.chat, let page: History = try? await api.read("conversations/\(id)/messages?limit=1") {
                active = page.conversation
                showingArchive = page.conversation.archived == true
                project = active?.project_id
                agent = page.conversation.default_agent_id
            }
            if let expanded = state.expandedProjects {
                expandedProjects = expanded.intersection(projects.map(\.id))
            } else {
                revealProject(project)
            }
            if let saved = drafts[key] {
                applyDraft(saved)
                restoreDraftSpace(saved)
            }
        } catch { stateURL = nil; issue = "上次窗口状态无法读取。" + error.localizedDescription }
    }

    private func applyDraft(_ saved: Draft?) {
        shareImagesWith = nil
        draft = saved?.text ?? ""
        draftImages = saved?.images ?? []
        draftFiles = saved?.files ?? []
        let decision = ClientFeatures.draftWorkflow(savedWorkflow: saved?.workflow ?? false,
                                                     legacyWorkflow: saved?.legacyWorkflow,
                                                     workflowSelection: saved?.workflowSelection)
        legacyCollaboration = decision.legacyConfirmation
        if decision.legacyConfirmation {
            useWorkflow = false
            recipient = nil
        } else {
            recipient = saved?.recipient.flatMap { deletedAgentNames[$0] == nil ? $0 : nil }
            useWorkflow = decision.useWorkflow
        }
        inference = saved?.inference
    }

    init(api: API = API(), root: URL = LocalService.dataDirectory) {
        self.api = api
        service = LocalService(root: root)
        permissions = PermissionSettings.shared(root)
        permissionChanges = permissions.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        listen()
    }
    deinit { events?.cancel() }

    var selected: Agent? { agents.first { $0.id == agent } }
    var folder: Project? { projects.first { $0.id == project } }
    var canSend: Bool {
        !loadingImages && online && active?.archived != true && !sending && !loading && !loadingSpaces && !needsSpace && (!useWorkflow || workflowAvailable)
            && hasInput && (draftImages.isEmpty || imageMode != nil)
    }
    private var key: String {
        active.map { "chat-\($0.id)" } ?? "new-\(agent)-\(project ?? 0)"
    }

    func report(_ error: Error) {
        if api.pipe?.running == false { online = false }
        issue = error.localizedDescription
    }

    func connect() async {
        guard !Self.restoringData, !connecting else { return }
        connecting = true
        defer { connecting = false }
        do {
            if api.pipe?.running != true {
                api.pipe = try service.connect()
            }
            if let capabilities: Capabilities = try? await api.read("capabilities") {
                ClientFeatures.applyServerFeatures(capabilities.features, plugins: capabilities.plugins ?? [])
            } else {
                ClientFeatures.applyServerFeatures(nil)
            }
            reconcileWorkflow()
            let index: Agents = try await api.read("agents")
            let folders: Projects = try await api.read("projects")
            applyAgents(index)
            projects = folders.projects
            if selected == nil { agent = index.default_agent_id }
            online = true
            listen()
            issue = nil
            await restore()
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

    // 普通会话的运行记录也有目录 ID，重试时仍让服务解析默认目录。
    private func restoreDraftSpace(_ saved: Draft?) {
        guard saved?.projectID == project else {
            restoreSpace(nil, missing: false)
            return
        }
        restoreSpace(saved?.space, missing: saved?.missing ?? false)
    }

    private func restoreSpace(_ id: Int?, missing: Bool) {
        selectedSpace = project == nil ? nil : id
        missingSpace = project != nil && missing
    }

    func renameProject(_ id: Int, to name: String) async {
        do {
            let updated: Project = try await api.read("projects/\(id)", "PUT", ["name": name])
            if let index = projects.firstIndex(where: { $0.id == id }) { projects[index] = updated }
        } catch { report(error) }
    }

    func setDefaultWorkspace(_ id: Int, root: String) async {
        do {
            let updated: Project = try await api.read("projects/\(id)/default-workspace", "PUT", ["root": root])
            if let index = projects.firstIndex(where: { $0.id == id }) { projects[index] = updated }
            if project == id { await refreshSpaces() }
            saveSoon()
        } catch { report(error) }
    }

    func deleteProject(_ id: Int) async {
        guard !sending else { return }
        sending = true
        defer { finishSubmission() }
        do {
            _ = try await api.request("projects/\(id)", "DELETE", ["confirm": true])
            sending = false
            projects.removeAll { $0.id == id }
            expandedProjects.remove(id)
            if project == id {
                select(nil, agent: selected?.id)
            }
            await refreshList()
        } catch {
            sending = false
            report(error)
        }
    }

    private func preference(_ name: String, _ id: Int?) -> String {
        "DogO.\(service.root.standardizedFileURL.path).\(name).\(id ?? 0)"
    }

    func chooseSpace(_ id: Int) {
        selectedSpace = id
        UserDefaults.standard.set(id, forKey: preference("space", project))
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
            if selectedSpace != nil && !spaces.contains(where: { $0.id == selectedSpace }) {
                missingSpace = true
                selectedSpace = nil
            }
            if followsDefault && !missingSpace {
                let recent = UserDefaults.standard.integer(forKey: preference("space", id))
                selectedSpace = result.default_workspace_id ?? (spaces.count == 1 ? spaces.first?.id : spaces.first { $0.id == recent }?.id)
                // 没有项目默认值时，将首次自动选中的目录固定到当前会话，避免其他会话改变它。
                followsDefault = result.default_workspace_id != nil || selectedSpace == nil
            }
            if let index = projects.firstIndex(where: { $0.id == id }) {
                let root = spaces.first { $0.id == result.default_workspace_id }?.root
                projects[index] = Project(id: id, name: projects[index].name, workspace_root: root)
            }
        } catch { if project == id && version == spaceVersion { missingSpace = true; report(error) } }
    }

    func agentName(_ id: Int?) -> String? {
        guard let id else { return nil }
        return agents.first { $0.id == id }?.name ?? deletedAgentNames[id]
    }

    private func applyAgents(_ index: Agents) {
        defaultAgent = index.default_agent_id
        deletedAgentNames = index.deleted_agent_names ?? [:]
        agents = index.agents
    }

    func setDefaultAgent(_ id: Int) async throws {
        let index: Agents = try await api.read("agents/\(id)/default", "PUT")
        applyAgents(index)
        if active == nil && draftEmpty && !sending {
            select(nil, agent: defaultAgent, project: project)
        }
    }

    func copyAgent(_ id: Int) async throws -> Agent {
        let copy: Agent = try await api.read("agents/\(id)/copy", "POST")
        agents.append(copy)
        return copy
    }

    func deleteAgent(_ id: Int) async throws {
        let index: Agents = try await api.read("agents/\(id)", "DELETE")
        applyAgents(index)
        if recipient == id { recipient = nil }
        if agent == id {
            agent = defaultAgent
            active?.default_agent_id = defaultAgent
            if let active { watch(active.id) }
        }
        if receiverProfile?.id == id {
            receiverProfile = nil
            receiverTools = nil
            inference = nil
            useWorkflow = false
        }
        saveSoon()
        await refreshList()
        await refreshReceiver()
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
            if ClientFeatures.isVisible(.collaboration) {
                if !workflowAvailable && useWorkflow {
                    issue = "该助手的协作流程已停用，请重新配置或关闭协作流程。"
                }
            } else {
                reconcileWorkflow()
            }
        } catch { if receiver?.id == id && !Task.isCancelled { report(error) } }
    }

    private var skillVersion = 0
    func refreshSkills() async {
        guard online else { return }
        let folder = project, space = selectedSpace
        skillVersion += 1
        let version = skillVersion
        var items = [SkillInfo]()
        var issues = [String]()
        // 两个目录互相独立。项目目录离线时，保留已安装的全局技能。
        do {
            let catalog: SkillCatalog = try await api.read("skills")
            items = catalog.skills.map { item in
                var global = item
                global.name = "global/" + item.name
                return global
            }
        } catch { issues.append("全局技能 · " + error.localizedDescription) }
        if let folder, let space {
            do {
                let catalog: SkillCatalog = try await api.read("projects/\(folder)/workspaces/\(space)/skills")
                items += catalog.skills
            } catch { issues.append("项目技能 · " + error.localizedDescription) }
        }
        guard version == skillVersion, project == folder, space == selectedSpace, !Task.isCancelled else { return }
        skills = items
        skillIssue = issues.isEmpty ? nil : issues.joined(separator: "\n")
    }

    func toggleArchive() {
        showingArchive.toggle()
        sidebarChats = [:]
        appliedListVersion = listVersion
        Task { await refreshList() }
    }

    func refreshList() async {
        guard online else { return }
        listVersion += 1
        let version = listVersion
        let keyword = search, archived = showingArchive
        do {
            let query = keyword.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? ""
            let result: Chats = try await api.read("conversations?all_scopes=true&archived=\(showingArchive)&search=" + query)
            // 移动会话和历史轮询可能同时刷新。只有已经展示过更新的结果才丢弃本次响应。
            guard version > appliedListVersion, keyword == search, archived == showingArchive, !Task.isCancelled else { return }
            appliedListVersion = version
            sidebarChats = Dictionary(grouping: result.conversations, by: \.project_id)
        } catch { if version == listVersion && !Task.isCancelled { report(error) } }
    }

    // 同组分支仅在所属目录中折叠，不能将移出项目的活动分支带回原目录。
    func sidebarRows(in folder: Int?, running: [LiveTask]) -> [Chat] {
        let rows = sidebarChats[folder] ?? []
        guard search.isEmpty, !showingArchive else { return rows }
        let pinned = rows.prefix { $0.pinned == true }
        var seen = Set<Int>()
        var groups = Set<String>()
        return (Array(pinned) + running.map(\.chat) + rows).compactMap { chat in
            guard chat.project_id == folder, seen.insert(chat.id).inserted else { return nil }
            guard let group = chat.branch_group else { return chat }
            guard groups.insert(group).inserted else { return nil }
            if let active, active.project_id == folder, active.archived != true, active.branch_group == group {
                return active
            }
            return chat
        }
    }

    // 已有未发送正文时为它建立空会话，草稿仅保存在本机窗口状态，不触发模型。
    func newChat() {
        if sending { pendingSelection = { [weak self] in self?.newChat() }; return }
        revealProject(project)
        if active != nil || draftEmpty {
            select(nil, project: project)
            return
        }
        let original = key
        var body: [String: Any] = ["agent_id": recipient ?? agent]
        if let project { body["project_id"] = project }
        sending = true
        Task {
            defer { finishSubmission() }
            do {
                let saved: Chat = try await api.read("conversations", "POST", body)
                guard original == key else { return }
                drafts[key] = nil
                active = saved
                conversationMode = draftMode
                sending = false
                select(nil, project: project)
                await refreshList()
            } catch { report(error) }
        }
    }

    private var navigation = 0
    private var pendingSelection: (() -> Void)?

    func openScope(_ folder: Int?) {
        if sending { pendingSelection = { [weak self] in self?.openScope(folder) }; return }
        navigation += 1
        let revision = navigation
        if !search.isEmpty || showingArchive {
            if let match = sidebarChats[folder]?.first { select(match) }
            return
        }
        let filter = folder.map { "project_id=\($0)" } ?? "ordinary=true"
        Task {
            do {
                let result: Chats = try await api.read("conversations?" + filter)
                guard revision == navigation else { return }
                let last = UserDefaults.standard.integer(forKey: preference("recent", folder))
                select(result.conversations.first { $0.id == last } ?? result.conversations.first, project: folder)
            } catch { if navigation == revision { report(error) } }
        }
    }

    func select(_ chat: Chat?, agent next: Int? = nil, project folderID: Int? = nil) {
        if sending {
            pendingSelection = { [weak self] in self?.select(chat, agent: next, project: folderID) }
            return
        }
        navigation += 1
        drafts[key] = Draft(text: draft, files: draftFiles.isEmpty ? nil : draftFiles, images: draftImages.isEmpty ? nil : draftImages, recipient: recipient, projectID: project, space: draftSpace, missing: missingSpace,
                            workflow: false, inference: inference, legacyWorkflow: legacyCollaboration ? true : nil,
                            workflowSelection: useWorkflow ? true : nil)
        watcher?.cancel()
        history = nil
        draftMode = nil
        active = chat
        loading = chat != nil
        let previousProject = project
        agent = chat?.default_agent_id ?? next ?? (defaultAgent == 0 ? agent : defaultAgent)
        project = chat == nil ? folderID : chat?.project_id
        spaceVersion += 1
        fetchingSpaces?.cancel()
        fetchingSpaces = nil
        if previousProject != project { spaces = [] }
        revealProject(project)
        let saved = drafts[key]
        applyDraft(saved)
        restoreDraftSpace(saved)
        if project != nil {
            loadingSpaces = true
            fetchingSpaces = Task {
                if !Task.isCancelled { await refreshSpaces() }
            }
        } else { loadingSpaces = false }
        if online { issue = nil }
        let archived = chat?.archived == true
        if showingArchive != archived || !search.isEmpty {
            search = ""
            showingArchive = archived
            appliedListVersion = listVersion
            sidebarChats = [:]
            Task { await refreshList() }
        }
        if let chat { watch(chat.id) }
        saveSoon()
    }

    @Published var loadingEarlier = false
    func loadEarlier() async {
        guard let chat = active?.id, let cursor = history?.earlier, !loadingEarlier else { return }
        loadingEarlier = true
        defer { loadingEarlier = false }
        do {
            let page: History = try await api.read("conversations/\(chat)/messages?limit=30&timeline=true&before=\(cursor)")
            guard active?.id == chat, history?.earlier == cursor else { return }
            history?.messages.insert(contentsOf: page.messages, at: 0)
            history?.earlier = page.earlier
        } catch { report(error) }
    }

    func watch(_ id: Int) {
        watcher?.cancel()
        watcher = Task {
            do {
                while !Task.isCancelled {
                    let snapshot: History = try await api.read("conversations/\(id)/messages?limit=30&timeline=true")
                    guard !Task.isCancelled, active?.id == id else { return }
                    if snapshot.conversation.project_id != project {
                        if sending {
                            try await Task.sleep(for: .milliseconds(100))
                            continue
                        }
                        select(snapshot.conversation)
                        return
                    }
                    active = snapshot.conversation
                    agent = snapshot.conversation.default_agent_id
                    history = snapshot
                    loading = false
                    if let failure = snapshot.progress.last_failure, seen[id] != failure.id, snapshot.recovery?.id != failure.id {
                        seen[id] = failure.id
                        issue = failure.error
                        if draftEmpty && !sending {
                            let images = try await loadImages(chat: id, ids: failure.images)
                            guard !Task.isCancelled, active?.id == id else { return }
                            guard draftEmpty && !sending else { continue }
                            draftImages = images
                            draft = failure.message
                            inference = failure.inference
                            if failure.workflow == true && !ClientFeatures.isVisible(.collaboration) {
                                recipient = nil
                                useWorkflow = false
                                legacyCollaboration = true
                            } else {
                                recipient = deletedAgentNames[failure.agent_id] == nil ? failure.agent_id : nil
                                useWorkflow = failure.workflow ?? false
                                legacyCollaboration = false
                            }
                            let missing = failure.workspace_id != nil && !spaces.contains { $0.id == failure.workspace_id }
                            restoreSpace(failure.workspace_id, missing: missing)
                        }
                    }
                    if snapshot.progress.turns.isEmpty {
                        await refreshList()
                        return
                    }
                    // 生成期间只请求进度，结束时再读取已提交的会话快照。
                    while !Task.isCancelled {
                        try await Task.sleep(for: .milliseconds(900))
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

    func insertSkill(_ skill: SkillInfo) {
        let mention = "$\(skill.name) "
        if skill.kind == "workflow" {
            guard ClientFeatures.isVisible(.collaboration) else { return }
            // 后端只把消息开头的流程技能视为调用，避免与助手预设的流程重复。
            draft = mention + draft
            useWorkflow = false
        } else {
            if let last = draft.last, !last.isWhitespace { draft.append(" ") }
            draft += mention
        }
    }

    func image(chat: Int, id: String) async throws -> Data {
        struct Attachment: Decodable { let data: Data }
        let attachment: Attachment = try await api.read("conversations/\(chat)/images/\(id)")
        return attachment.data
    }

    private func loadImages(chat: Int, ids: [String]?) async throws -> [Data] {
        var result = [Data]()
        for id in ids ?? [] {
            result.append(try await image(chat: chat, id: id))
        }
        return result
    }

    func editPrompt(_ message: Message) async {
        guard let chat = active?.id, draftEmpty, !sending else { return }
        do {
            let images = try await loadImages(chat: chat, ids: message.images)
            guard active?.id == chat, draftEmpty, !sending else { return }
            draftImages = images
            draft = message.content
            recipient = message.agent_id
            useWorkflow = false
        } catch { report(error) }
    }

    func attach(_ files: [TextAttachment]) throws {
        let next = draftFiles + files
        guard next.count <= 12, (draft + next.map(\.content).joined()).utf8.count <= 62 * 1024 else {
            throw Problem(error: "最多添加 12 个文本文件，文件与草稿合计不超过 62 KiB。")
        }
        draftFiles = next
    }

    // 复用请求编号时同时核对目标 Run，网络重试也不能让引导变成普通排队消息。
    private func postTurn(_ id: Int, body: [String: Any], steering run: Int? = nil) async throws {
        let identity: [String: Any] = run.map { ["run_id": $0, "body": body] } ?? body
        let payload = try JSONSerialization.data(withJSONObject: identity, options: .sortedKeys)
        if admissions[id]?.payload != payload { admissions[id] = (payload, UUID().uuidString) }
        var request = body
        request["request_id"] = admissions[id]?.id
        persist()
        let path = "conversations/\(id)/turns" + (run.map { "/\($0)/steer" } ?? "")
        _ = try await api.request(path, "POST", request)
        admissions[id] = nil
    }

    var guidanceTarget: Turn? {
        guard let turn = history?.progress.turns.first, turn.acceptsGuidance else { return nil }
        if !draftImages.isEmpty && !models.contains(where: { $0.id == turn.running_model && $0.image_mode != nil }) { return nil }
        return turn
    }
    /// 运行中的回合。权限切换作用于它，不要求它接受引导。
    var runningPermissionTarget: Turn? {
        guard let turn = history?.progress.turns.first, turn.status == "running" else { return nil }
        return turn
    }
    var canSteer: Bool {
        !loadingImages && online && active?.archived != true && !sending && !loading && guidanceTarget != nil && hasInput
    }

    func steer(_ turn: Turn) async {
        guard let id = active?.id, history?.conversation.id == id, canSteer,
              history?.progress.turns.first?.id == turn.id else { return }
        let text = composedMessage
        guard text.utf8.count <= 64 * 1024 else { issue = "内容过长，请拆分消息或减少附件。"; return }
        sending = true
        issue = nil
        defer { finishSubmission() }
        do {
            // 只追加内容，继续使用执行中的助手、目录、权限和模型。
            var body: [String: Any] = ["message": text]
            if !draftImages.isEmpty { body["images"] = draftImages.map { $0.base64EncodedString() } }
            try await postTurn(id, body: body, steering: turn.id)
            guard active?.id == id else { return }
            if composedMessage == text { draft = "" }
            draftImages = []
            draftFiles = []
            shareImagesWith = nil
            watch(id)
        } catch {
            report(error)
            if active?.id == id { watch(id) }
        }
    }

    @Published private(set) var switchingPermission = false

    /// 服务确认后才修改会话选择。迟到的响应不能改变另一个会话的模式。
    func setPermissionMode(_ selection: PermissionMode?, for turn: Turn) async {
        guard !switchingPermission, let id = active?.id, history?.conversation.id == id,
              runningPermissionTarget?.id == turn.id, online else { return }
        let mode = selection ?? permissions.mode(for: turn.agent_id)
        switchingPermission = true
        defer { switchingPermission = false }
        issue = nil
        do {
            _ = try await api.request(
                "conversations/\(id)/turns/\(turn.id)/permission", "POST", ["mode": mode.rawValue]
            )
            guard active?.id == id else { return }
            conversationMode = selection
            if history?.progress.turns.first?.id == turn.id {
                history?.progress.turns[0].permission_mode = mode
            }
            watch(id)
        } catch {
            guard active?.id == id else { return }
            report(error)
        }
    }

    // 重连时能力可能变化，已勾选流程的草稿必须经用户确认才能改为普通发送。
    private func reconcileWorkflow() {
        guard useWorkflow, !ClientFeatures.isVisible(.collaboration) else { return }
        useWorkflow = false
        if hasInput {
            legacyCollaboration = true
            recipient = nil
        }
    }

    func submit() async {
        reconcileWorkflow()
        if legacyCollaboration {
            legacySendConfirmation = true
            return
        }
        await sendDraft(legacy: false)
    }

    func confirmLegacySend() async {
        legacyCollaboration = false
        legacySendConfirmation = false
        useWorkflow = false
        recipient = nil
        await sendDraft(legacy: true)
    }

    func cancelLegacySend() {
        legacySendConfirmation = false
    }

    // 新分支走普通回合入口。原会话草稿由 select 保存，失败时新问题留在分支中。
    func regenerate(source: Chat, question: Message, text: String, executor: Int, grouped: Bool = true) async {
        guard !sending, online, !loadingSpaces, !needsSpace, active?.id == source.id,
              source.project_id == project, let position = question.question_position,
              !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        let space = selectedSpace
        let replayInference = receiver?.id == executor ? inference : nil
        sending = true
        defer { finishSubmission() }
        do {
            let images = try await loadImages(chat: source.id, ids: question.images)
            let branchMode = conversationMode ?? permissions.mode(for: executor)
            var request: [String: Any] = ["branch": grouped, "position": position, "original": question.content, "agent_id": executor]
            if let project { request["project_id"] = project }
            let branch: Chat = try await api.read("conversations/\(source.id)/fork", "POST", request)
            sending = false
            select(branch)
            inference = replayInference
            Task { await refreshList() }
            conversationMode = branchMode
            selectedSpace = space
            draft = text
            draftImages = images
            sending = true
            var body: [String: Any] = ["message": text, "permission_mode": branchMode.rawValue]
            if let replayInference { body["inference"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(replayInference)) }
            if !images.isEmpty { body["images"] = images.map { $0.base64EncodedString() } }
            if let space { body["workspace_id"] = space }
            try await postTurn(branch.id, body: body)
            monitorTasks()
            if draft == text { draft = ""; draftImages = [] }
            watch(branch.id)
        } catch { report(error) }
    }

    private func sendDraft(legacy: Bool) async {
        let original = key
        let submittedMode = permissionMode
        if loadingSpaces { await fetchingSpaces?.value }
        guard key == original, canSend else { return }
        let text = composedMessage
        guard text.utf8.count <= 64 * 1024 else { issue = "内容过长，请拆分消息或减少附件。"; return }
        sending = true
        issue = nil
        defer { finishSubmission() }
        do {
            if active == nil {
                var body: [String: Any] = ["agent_id": recipient ?? agent]
                if let project { body["project_id"] = project }
                let created: Chat = try await api.read("conversations", "POST", body)
                drafts[key] = nil
                active = created
                agent = created.default_agent_id
                recipient = nil
                conversationMode = draftMode
                draftMode = nil
                if showingArchive { toggleArchive() }
                revealProject(project)
                let position = chats.prefix { $0.pinned == true }.count
                appliedListVersion = listVersion
                if !chats.contains(where: { $0.id == created.id }) {
                    sidebarChats[project, default: []].insert(created, at: position)
                }
            }
            guard let id = active?.id else { return }
            var body: [String: Any] = ["message": text, "permission_mode": submittedMode.rawValue]
            if let shareImagesWith, shareImagesWith == selectedModel, !legacy {
                body["share_images_with"] = shareImagesWith
            }
            if !draftImages.isEmpty { body["images"] = draftImages.map { $0.base64EncodedString() } }
            if let selectedSpace { body["workspace_id"] = selectedSpace }
            if !legacy {
                if let recipient { body["agent_id"] = recipient }
                if useWorkflow && ClientFeatures.isVisible(.collaboration) { body["workflow"] = true }
            }
            if let inference { body["inference"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(inference)) }
            try await postTurn(id, body: body)
            monitorTasks()
            if composedMessage == text { draft = "" }
            draftImages = []
            draftFiles = []
            shareImagesWith = nil
            useWorkflow = false
            legacyCollaboration = false
            loading = true
            watch(id)
        } catch { report(error) }
    }

    func control(_ run: Int, action: String, rework: [String:Any]? = nil) async {
        guard let id = active?.id else { return }
        do {
            let body = rework.map { ["rework": $0] }
            _ = try await api.request("conversations/\(id)/runs/\(run)/\(action)", "POST", body)
            guard active?.id == id else { return }
            monitorTasks()
            watch(id)
        } catch { issue = error.localizedDescription }
    }

    func decide(_ turn: Turn, allow: Bool, scope: String = "once") async {
        guard let id = active?.id, let command = turn.command, command.pending,
              history?.progress.turns.first == turn, deciding == nil else { return }
        deciding = command.id
        defer { deciding = nil }
        do {
            _ = try await api.request("conversations/\(id)/turns/\(turn.id)/commands/\(command.id)",
                                      "POST", ["allow": allow, "scope": scope])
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
                if active?.id == chat.id {
                    if updated.project_id != project {
                        select(updated)
                    } else if updated.archived == true && chat.archived != true {
                        select(nil, agent: agent, project: project)
                    } else {
                        active = updated
                        agent = updated.default_agent_id
                        if chat.default_agent_id != updated.default_agent_id { recipient = nil; inference = nil }
                        if updated.archived != true && showingArchive { toggleArchive() }
                    }
                }
            } else {
                _ = try await api.request("conversations/\(chat.id)", "DELETE")
                if active?.id == chat.id { select(nil, project: project) }
                drafts["chat-\(chat.id)"] = nil
                permissions.conversations[chat.id] = nil
                admissions[chat.id] = nil
                saveSoon()
            }
            await refreshList()
        } catch { report(error) }
    }
}

// 同一数据目录的窗口共享默认设置。会话覆盖按目录保存；完全放行只在当前窗口存活期内生效，不写入磁盘。
// 这里只保存后续任务要用的选择，运行中的回合另行通过控制接口切换。
@MainActor
final class PermissionSettings: ObservableObject {
    private static var instances = [URL: PermissionSettings]()
    static func shared(_ root: URL) -> PermissionSettings {
        if let settings = instances[root] { return settings }
        let settings = PermissionSettings(root: root)
        instances[root] = settings
        return settings
    }

    private let key: String
    @Published private var defaults: [String: String]
    @Published var conversations = [Int: PermissionMode]() {
        didSet {
            let saved = conversations.filter { $0.value != .full }.map { (String($0.key), $0.value.rawValue) }
            UserDefaults.standard.set(Dictionary(uniqueKeysWithValues: saved), forKey: key + ".chats")
        }
    }

    private init(root: URL) {
        key = "DogO.permissions." + root.standardizedFileURL.path
        defaults = UserDefaults.standard.dictionary(forKey: key) as? [String: String] ?? [:]
        let stored = UserDefaults.standard.dictionary(forKey: key + ".chats") as? [String: String] ?? [:]
        for (id, value) in stored {
            if let chat = Int(id), let mode = PermissionMode(rawValue: value), mode != .full { conversations[chat] = mode }
        }
    }
    func configured(_ agent: Int?) -> PermissionMode? {
        defaults[agent.map(String.init) ?? "global"].flatMap(PermissionMode.init)
    }
    func setDefault(_ mode: PermissionMode?, agent: Int?) {
        defaults[agent.map(String.init) ?? "global"] = mode?.rawValue
        UserDefaults.standard.set(defaults, forKey: key)
    }
    func mode(for agent: Int) -> PermissionMode {
        configured(agent) ?? configured(nil) ?? .workspace
    }
}

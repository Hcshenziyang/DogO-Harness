import Foundation
import Combine

/// 侧栏展开状态独立发布：收起/展开项目不该让主界面（会话记录）跟着重绘。
@MainActor
final class ProjectExpansion: ObservableObject {
    @Published var ids = Set<Int>()
    #if DOGO_BRANCHES
    @Published var foldedBranches = Set<Int>()
    #endif
}

/// 搜索输入和翻页只刷新侧栏。聊天区单独观察当前对话树需要的分支。
@MainActor
final class SidebarResults: ObservableObject {
    @Published var search = ""
    @Published fileprivate(set) var groups = [Int?: [Chat]]()
    @Published fileprivate(set) var next: String?
    @Published fileprivate(set) var loadingMore = false
    fileprivate var query = ""
    fileprivate var pages = 1

    fileprivate func reset() {
        groups = [:]
        next = nil
        query = ""
        pages = 1
    }
}

// 输入框逐字更新，其他视图只关心草稿是否为空。
@MainActor
final class ComposerInput: ObservableObject {
    @Published var text = "" {
        didSet {
            revision &+= 1
            hasText = text.unicodeScalars.contains { !CharacterSet.whitespacesAndNewlines.contains($0) }
        }
    }
    private(set) var revision = 0
    private(set) var hasText = false

    var completionToken: Substring? {
        // 技能名最多 64 字符，加上 $global/。多看一位，防止把长词的后缀当作补全。
        let limit = 64 + "$global/".count
        let tail = text.suffix(limit + 1)
        let start = tail.lastIndex(where: \.isWhitespace).map { text.index(after: $0) } ?? tail.startIndex
        let token = text[start...]
        guard token.first == "$" || token.first == "/", token.count <= limit else { return nil }
        return token
    }
}

@MainActor
final class Workspace: ObservableObject {
    @Published var receiver: Agent? {
        didSet {
            if receiver?.model != oldValue?.model { shareImagesWith = nil }
        }
    }
    var defaultAgent: Int { receiver?.id ?? 0 }
    @Published var projects = [Project]()
    let sidebar = SidebarResults()
    var sidebarChats: [Int?: [Chat]] { sidebar.groups }
    #if DOGO_BRANCHES
    @Published private(set) var branchChats = [Chat]()
    private var branchRevision = 0
    #endif
    var chats: [Chat] { sidebarChats[project] ?? [] }
    let expansion = ProjectExpansion()
    var expandedProjects: Set<Int> {
        get { expansion.ids }
        set { expansion.ids = newValue }
    }
    func revealProject(_ id: Int?) {
        if let id { expansion.ids.insert(id) }
    }
    /// 收起项目只改侧栏自己的集合；openScope 返回前会核对该项目是否仍展开。
    @Published var showingArchive = false
    var search: String {
        get { sidebar.search }
        set { sidebar.search = newValue }
    }
    @Published var project: Int? { didSet { if project != oldValue { saveSoon() } } }
    @Published var spaces = [FileWorkspace]()
    // 草稿只记录显式选择，以便下次打开时跟随最新的项目默认目录。
    private var followsDefault = true
    private var draftSpace: Int? { followsDefault ? nil : selectedSpace }
    @Published var selectedSpace: Int? {
        didSet {
            followsDefault = selectedSpace == nil
            saveSoon()
            if oldValue != selectedSpace { skills = []; shareImagesWith = nil }
            if selectedSpace != nil { missingSpace = false }
        }
    }
    @Published var missingSpace = false { didSet { if missingSpace != oldValue { saveSoon() } } }
    var needsSpace: Bool { missingSpace || (project != nil && spaces.count > 1 && selectedSpace == nil) }
    @Published var loadingSpaces = false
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
        conversationMode ?? permissions.mode
    }

    struct TaskDraft: Codable, Equatable {
        struct Link: Codable, Equatable {
            let id, run: Int
            init(_ task: TaskSnapshot) { id = task.id; run = task.run }
        }

        var continuation: Link?
        var correction = false
        var acceptance = ""
        var criteria: String { acceptance.trimmingCharacters(in: .whitespacesAndNewlines) }
        var custom: Bool { continuation != nil || !criteria.isEmpty }

        func fields(previous: TaskSnapshot?) throws -> [String: Any] {
            if let link = continuation {
                guard let previous, previous.can_continue, link == Link(previous) else {
                    throw Problem(error: "上次任务已有变化。请重新选择要继续的任务或新建任务。")
                }
                var values: [String: Any] = ["task_id": link.id, "previous_run": link.run]
                if correction { values["correction"] = true }
                return values
            }
            guard criteria.unicodeScalars.count <= 1000 else { throw Problem(error: "验收条件最多 1000 字。") }
            return criteria.isEmpty ? [:] : ["acceptance": criteria]
        }
    }
    @Published var taskDraft = TaskDraft() {
        didSet { if oldValue != taskDraft { saveSoon() } }
    }
    var previousTask: TaskSnapshot? {
        guard let history, history.conversation.id == active?.id, history.progress.turns.isEmpty,
              let latest = history.latest_task, latest.can_continue, latest.status != "paused",
              history.pausedRun(latest.run) == nil else { return nil }
        return latest
    }
    var continuingTask: TaskSnapshot? {
        guard let latest = previousTask, taskDraft.continuation == TaskDraft.Link(latest) else { return nil }
        return latest
    }

    func resumeMode(_ task: TaskSnapshot) -> PermissionMode {
        let bound = task.automatic ? permissionMode.restricted(to: permissions.mode) : permissionMode
        return task.permission_mode?.restricted(to: bound) ?? bound
    }
    @Published var inference: Inference? {
        didSet {
            if oldValue?.model != inference?.model { shareImagesWith = nil }
            if oldValue != inference { saveSoon() }
        }
    }
    @Published var models = [ModelChoice]()
    @Published var skills = [SkillInfo]()
    @Published var skillIssue: String?
    @Published var receiverTools: AssistantTools?
    @Published private(set) var firstWelcome = false
    var usableSkills: [SkillInfo] {
        guard receiverTools?.read_file == true, let prefs = receiver?.preferences,
              prefs.skill_mode != "off" else { return [] }
        let bound = skills.filter { $0.issue == nil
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
            if active?.id != oldValue?.id { saveSoon() }
            if let active, active.archived != true, oldValue?.id != active.id || oldValue?.project_id != active.project_id {
                UserDefaults.standard.set(active.id, forKey: preference("recent", active.project_id))
            }
        }
    }
    // 仅在当前窗口保留阅读位置，不写入草稿或触发全局刷新。
    var readingPositions: [Int: TranscriptQuestion.ID] = [:]
    private struct Bookmark {
        let id: TranscriptQuestion.ID
        let fingerprint: Int
        let before: Int?
    }
    private var bookmarks = [Int: Bookmark]()
    // 阅读页与最新页不相邻时，明确显示缺口。只保存游标和行标识，不缓存离开的会话正文。
    private struct Gap {
        let lower, upper: Int
        let row: String
    }
    private var gap: Gap?
    var gapRow: String? { gap?.row }
    @Published var history: History?
    let input = ComposerInput()
    private var draftChanges = Set<AnyCancellable>()
    var draft: String {
        get { input.text }
        set { input.text = newValue }
    }
    @Published var loadingImages = false
    private var attachmentRevision = 0

    // 追加时沿用既有 ID。按 ID 移除时调用方已同步删去对应 ID，等长替换则视为新附件。
    private func attachmentIDs<T: Equatable>(_ ids: [UUID], old: [T], new: [T]) -> [UUID] {
        attachmentRevision &+= 1
        guard ids.count == old.count else { return ids }
        return new.indices.map { i in
            i < old.count && old[i] == new[i] ? ids[i] : UUID()
        }
    }

    private(set) var draftImageIDs: [UUID] = []
    @Published var draftImages = [Data]() {
        didSet {
            draftImageIDs = attachmentIDs(draftImageIDs, old: oldValue, new: draftImages)
            saveSoon()
        }
    }
    func removeImage(_ id: UUID) {
        guard !sending, let index = draftImageIDs.firstIndex(of: id) else { return }
        draftImageIDs.remove(at: index)
        draftImages.remove(at: index)
    }
    @Published var shareImagesWith: String?
    @Published var schedulingEnabled = true {
        didSet {
            if oldValue != schedulingEnabled { shareImagesWith = nil }
            #if DOGO_BRANCHES
            side?.schedulingEnabled = schedulingEnabled
            #endif
        }
    }
    var fixedController: Bool {
        schedulingEnabled && receiver.map { !$0.model.hasPrefix("cli/") } == true
    }
    func allowsSessionModel(_ id: String) -> Bool {
        guard schedulingEnabled, let receiver else { return true }
        return receiver.model == id || (receiver.model.hasPrefix("cli/") && id.hasPrefix("cli/"))
    }
    // 老草稿可以保留用户选择，但不能替换调度模型或改变图片的授权目标。
    var sessionInference: Inference? {
        guard let inference, allowsSessionModel(inference.model) else { return nil }
        return inference
    }
    var selectedModel: String? { sessionInference?.model ?? receiver?.model }
    var currentInference: Inference {
        return sessionInference ?? Inference(model: receiver?.model ?? "", effort: receiver?.preferences?.effort ?? "")
    }
    var imageMode: String? {
        models.first { $0.id == selectedModel }?.image_mode
    }
    private(set) var draftFileIDs: [UUID] = []
    @Published var draftFiles = [TextAttachment]() {
        didSet {
            draftFileIDs = attachmentIDs(draftFileIDs, old: oldValue, new: draftFiles)
            saveSoon()
        }
    }
    func removeFile(_ id: UUID) {
        guard !sending, let index = draftFileIDs.firstIndex(of: id) else { return }
        draftFileIDs.remove(at: index)
        draftFiles.remove(at: index)
    }
    var draftEmpty: Bool { draft.isEmpty && draftImages.isEmpty && draftFiles.isEmpty }
    var composedMessage: String { draft + draftFiles.map(\.content).joined() }
    private var hasInput: Bool {
        !draftImages.isEmpty || !draftFiles.isEmpty || input.hasText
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

    func activityLabel(_ task: LiveTask) -> String {
        if task.status == "queued" { return "排队中" }
        if task.pending { return "等待审批" }
        if task.question == true { return "等待你的回答" }
        if let name = task.name, let label = Supervision.labels[name] { return label }
        return task.kind == "tool" ? task.name ?? "执行工具" : "正在处理"
    }

    private func monitorTasks() {
        guard !closed else { return }
        #if DOGO_BRANCHES
        guard primary == nil else { return } // 右栏不显示侧栏任务列表。
        #endif
        monitor?.cancel()
        monitor = Task { [weak self, api] in
            defer { if !Task.isCancelled { self?.monitor = nil } }
            do {
                while !Task.isCancelled {
                    let list: ActivityList = try await api.read("activity")
                    guard !Task.isCancelled, self != nil else { return }
                    if self?.tasks != list.tasks { self?.tasks = list.tasks }
                    if list.tasks.isEmpty { return }
                    try await Task.sleep(for: .milliseconds(650))
                }
            } catch { if !Task.isCancelled { self?.report(error) } }
        }
    }

    private var closed = false
    private var events: AnyCancellable?
    private var eventDrain: Task<Void, Never>?
    private var pendingChats = Set<Int>()
    private var progressRevision = 0

    private func listen() {
        // 管道在主队列发布。只记录脏会话，不在通知队列里堆积逐条的读请求。
        events = NotificationCenter.default.publisher(for: .harnessProgress).sink { [weak self] note in
            guard let self, let chat = note.object as? Int, self.online, !self.connecting else { return }
            self.pendingChats.insert(chat)
            guard self.eventDrain == nil else { return }
            self.eventDrain = Task { [weak self] in
                while !Task.isCancelled {
                    do { try await Task.sleep(for: .milliseconds(80)) } catch { return }
                    guard let self else { return }
                    let chats = self.pendingChats
                    self.pendingChats.removeAll()
                    await self.receiveEvents(chats)
                    if self.pendingChats.isEmpty {
                        self.eventDrain = nil
                        return
                    }
                }
            }
        }
    }

    private func receiveEvents(_ chats: Set<Int>) async {
        guard online, !connecting, !closed else { return }
        if monitor == nil { monitorTasks() }
        if let id = active?.id, chats.contains(id), !loading {
            do { try await refreshProgress(id) }
            catch { if !Task.isCancelled { report(error) } }
        }
        #if DOGO_BRANCHES
        guard primary == nil else { return }
        #endif
        guard !Task.isCancelled, search.isEmpty, !showingArchive else { return }
        if chats.contains(where: { id in
            id != active?.id && !sidebarChats.values.contains { rows in rows.contains { $0.id == id } }
        }) { await refreshList() }
    }

    // 通知和兜底轮询都走同一路径。新快照、更新的请求可以令在途响应失效。
    private func refreshProgress(_ id: Int) async throws {
        progressRevision += 1
        let revision = progressRevision
        let state: ProgressState = try await api.read("conversations/\(id)/progress")
        guard revision == progressRevision, !Task.isCancelled, active?.id == id, !closed else { return }
        if state.turns.isEmpty || history?.progress.turns.map(\.id) != state.turns.map(\.id)
            || history?.progress.last_failure?.id != state.last_failure?.id {
            watch(id)
        } else if history?.progress.turns != state.turns {
            history?.progress = state
        }
    }

    func maintainConnection() async {
        var delay = 1
        while !Task.isCancelled && !closed {
            do { try await Task.sleep(for: .seconds(delay)) } catch { break }
            guard !Task.isCancelled, !closed else { break }
            guard !connecting, !Self.restoringData else { continue }
            // 首次读取超时时进程和管道可能仍然存活。只重试连接初始化，
            // 不重发消息、工具请求或用户操作。多窗口继续复用原来的服务。
            if online && api.pipe?.running == true {
                delay = 1
                continue
            }
            online = false
            await connect()
            delay = online ? 1 : min(delay * 2, 30)
        }
    }
    func closeWindow() {
        guard !closed else { return }
        closed = true
        #if DOGO_BRANCHES
        closeSide()
        #endif
        if let stateURL { Self.openWindows.remove(stateURL) }
        watcher?.cancel()
        monitor?.cancel()
        pendingSave?.cancel()
        events?.cancel()
        eventDrain?.cancel()
        fetchingSpaces?.cancel()
        #if DOGO_BRANCHES
        if primary != nil { return } // closeSide 已把草稿交回主栏。
        #endif
        persist()
    }
    private struct Draft: Codable {
        var text: String
        var files: [TextAttachment]?
        var images: [Data]?
        var projectID: Int?
        var space: Int?
        var missing: Bool
        var inference: Inference?
        var task: TaskDraft?

        var hasEdits: Bool {
            !text.isEmpty || files != nil || images != nil || inference != nil || task != nil || space != nil || missing
        }
    }
    private var drafts = [String: Draft]()
    private var admissions: [Int: (payload: Data, id: String)] = [:]
    private var listVersion = 0
    private var appliedListVersion = 0
    private var spaceVersion = 0
    private var fetchingSpaces: Task<Void, Never>?

    private struct WindowState: Codable {
        let project: Int?, chat: Int?
        let drafts: [String: Draft]
        let requests: [Int: RequestID]
        var expandedProjects: Set<Int>?

        func write(to url: URL) throws {
            let data = try JSONEncoder().encode(self)
            try data.write(to: url, options: .atomic)
            try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
        }
    }
    // 防抖保存和退出时的同步刷新共用队列，旧快照不能晚于新快照落盘。
    private let windowWrites = DispatchQueue(label: "DogO.window-writes", qos: .utility)
    private struct RequestID: Codable { let payload: Data; let id: String }
    // 所有窗口共用同一个服务。恢复期间停止旧窗口落盘和自动重连。
    private static var openWindows = Set<URL>()
    private static var restoringData = false
    @Published var managingData = false
    private var stateURL: URL?
    @Published private var restoring = false
    var restoringWindow: Bool { connecting && restoring }
    private var pendingSave: Task<Void,Never>?

    func enableRestore(_ window: String) {
        guard stateURL == nil, window == "main" || UUID(uuidString: window) != nil else { return }
        let url = service.root.appendingPathComponent("window-\(window).json")
        stateURL = url
        // 从打开窗口到读完旧状态前都禁止写回，包括服务连接期间的关闭和退出。
        restoring = FileManager.default.fileExists(atPath: url.path)
        if window == "main" { firstWelcome = !restoring }
        Self.openWindows.insert(url)
    }
    func saveSoon() {
        #if DOGO_BRANCHES
        if let primary { primary.saveSoon(); return }
        #endif
        guard stateURL != nil, online, !restoring, !closed else { return }
        pendingSave?.cancel()
        pendingSave = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(220)) } catch { return }
            guard !Task.isCancelled else { return }
            self?.pendingSave = nil
            await self?.saveWindow()
        }
    }

    private func saveWindow() async {
        #if DOGO_BRANCHES
        if let primary { await primary.saveWindow(); return }
        #endif
        guard !Self.restoringData, let url = stateURL, defaultAgent != 0, !restoring, !closed else { return }
        pendingSave?.cancel()
        pendingSave = nil
        let state = windowState()
        do {
            try await withCheckedThrowingContinuation { continuation in
                windowWrites.async {
                    continuation.resume(with: Result { try state.write(to: url) })
                }
            }
        } catch { if issue == nil { issue = "草稿未保存。" + error.localizedDescription } }
    }

    // 仅关闭窗口、退出应用和备份/恢复需要同步屏障。
    func persist() {
        #if DOGO_BRANCHES
        if let primary { primary.persist(); return }
        #endif
        guard !Self.restoringData, let url = stateURL, defaultAgent != 0, !restoring else { return }
        do { try flushWindow(to: url) }
        catch { if issue == nil { issue = "草稿未保存。" + error.localizedDescription } }
    }

    private func flushWindow(to url: URL) throws {
        pendingSave?.cancel()
        pendingSave = nil
        let state = windowState()
        try windowWrites.sync { try state.write(to: url) }
    }

    private var currentDraft: Draft {
        Draft(text: draft, files: draftFiles.isEmpty ? nil : draftFiles, images: draftImages.isEmpty ? nil : draftImages,
              projectID: project, space: draftSpace, missing: missingSpace, inference: inference,
              task: taskDraft.custom ? taskDraft : nil)
    }

    // 查询记录、恢复操作和权限选择都要使用发起追踪的同一栏。
    func traceOwner(for chat: Int?) -> Workspace {
        #if DOGO_BRANCHES
        if let chat, let side, side.active?.id == chat { return side }
        #endif
        return self
    }

    #if DOGO_BRANCHES
    @Published private(set) var side: Workspace?
    private(set) weak var primary: Workspace?
    // 只用于下一次打开上级正文，不持久化，也不覆盖其他会话的阅读位置。
    var pendingForkPosition: Int?

    func openSide(_ chat: Chat, quote: String = "") throws {
        guard primary == nil, !sending, side?.sending != true, let source = active,
              source.id != chat.id, source.project_id == chat.project_id,
              source.branch_group != nil, source.branch_group == chat.branch_group else {
            throw Problem(error: "请等待提交完成或重新打开对话树")
        }
        closeSide()
        let peer = Workspace(api: api, root: service.root)
        peer.primary = self
        peer.online = online
        peer.receiver = receiver
        peer.schedulingEnabled = schedulingEnabled
        peer.models = models
        peer.projects = projects
        peer.drafts["chat-\(chat.id)"] = drafts["chat-\(chat.id)"]
        peer.admissions[chat.id] = admissions[chat.id]
        peer.select(chat)
        if peer.drafts[peer.key] == nil && project != nil {
            peer.restoreSpace(draftSpace, missing: missingSpace)
        }
        if !quote.isEmpty { peer.draft = quote }
        side = peer
        saveSoon()
    }

    func closeSide() {
        guard let peer = side else { return }
        if let id = peer.active?.id {
            drafts[peer.key] = peer.currentDraft
            admissions[id] = peer.admissions[id]
        }
        side = nil
        peer.closeWindow()
        saveSoon()
    }
    #endif

    private func windowState() -> WindowState {
        var all = drafts
        all[key] = currentDraft
        var requests = admissions
        #if DOGO_BRANCHES
        if let peer = side, let id = peer.active?.id {
            all[peer.key] = peer.currentDraft
            requests[id] = peer.admissions[id]
        }
        #endif
        return WindowState(project: project, chat: active?.id, drafts: all,
                           requests: requests.mapValues { RequestID(payload: $0.payload, id: $0.id) },
                           expandedProjects: expandedProjects)
    }
    func manageData(in folder: URL, restore: Bool) async throws -> URL {
        struct Receipt: Decodable { let directory: String }
        guard online, !sending, !managingData, !Self.restoringData else {
            throw Problem(error: "请等待本地服务就绪。")
        }
        guard Self.openWindows.count <= 1 else { throw Problem(error: "请先关闭其他 DogO 窗口。") }
        guard let stateURL, defaultAgent != 0, !restoring else { throw Problem(error: "窗口草稿尚未就绪。") }
        try flushWindow(to: stateURL)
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

    // 返回启动期间是否有尚未安排保存的输入或导航。
    private func restore() async -> Bool {
        guard restoring, let url = stateURL else { return !online && (currentDraft.hasEdits || navigation > 0) }
        defer { if !closed { restoring = false } }
        do {
            let state: WindowState = try await withCheckedThrowingContinuation { continuation in
                windowWrites.async {
                    continuation.resume(with: Result {
                        try JSONDecoder().decode(WindowState.self, from: Data(contentsOf: url))
                    })
                }
            }
            guard !closed else { return false }
            var restored: Chat?
            if let id = state.chat, navigation == 0 {
                let page: History? = try? await api.read("conversations/\(id)/messages?limit=1")
                restored = page?.conversation
            }
            guard !closed else { return false }
            // 连接失败后可能已经输入或切换过。按会话合并，空占位不能抹掉旧草稿。
            drafts.merge(state.drafts) { live, saved in live.hasEdits ? live : saved }
            admissions.merge(state.requests.mapValues { ($0.payload, $0.id) }) { live, _ in live }
            let editing = currentDraft.hasEdits || loadingImages || draftMode != nil
            if !editing, navigation == 0, active == nil, project == nil {
                if let restored {
                    active = restored
                    showingArchive = restored.archived == true
                    project = restored.project_id
                } else if projects.contains(where: { $0.id == state.project }) {
                    project = state.project
                }
            }
            if let expanded = state.expandedProjects {
                expandedProjects.formUnion(expanded.intersection(projects.map(\.id)))
            } else { revealProject(project) }
            if !editing, let saved = drafts[key] {
                applyDraft(saved)
                restoreDraftSpace(saved)
            }
            return editing || navigation > 0
        } catch {
            Self.openWindows.remove(url)
            stateURL = nil
            issue = "上次窗口状态无法读取。" + error.localizedDescription
            return false
        }
    }

    private func applyDraft(_ saved: Draft?) {
        shareImagesWith = nil
        taskDraft = saved?.task ?? TaskDraft()
        draft = saved?.text ?? ""
        draftImages = saved?.images ?? []
        draftFiles = saved?.files ?? []
        inference = saved?.inference
    }

    init(api: API = API(), root: URL = LocalService.dataDirectory) {
        self.api = api
        service = LocalService(root: root)
        permissions = PermissionSettings.shared(root)
        // @Published 在赋值前发布，此时 input.text 仍是旧值。
        input.$text.dropFirst().sink { [weak self] text in
            guard let self else { return }
            if text.isEmpty != self.input.text.isEmpty { self.objectWillChange.send() }
            self.saveSoon()
        }.store(in: &draftChanges)
        expansion.$ids.removeDuplicates().dropFirst().sink { [weak self] _ in
            self?.saveSoon()
        }.store(in: &draftChanges)
        permissionChanges = permissions.objectWillChange.sink { [weak self] _ in
            self?.objectWillChange.send()
            Task { @MainActor [weak self] in
                guard let self, self.online else { return }
                do { try await self.syncAutomationPermissions() } catch { self.report(error) }
            }
        }
        listen()
    }
    deinit {
        monitor?.cancel()
        watcher?.cancel()
        eventDrain?.cancel()
        pendingSave?.cancel()
    }

    var folder: Project? { projects.first { $0.id == project } }
    var canSend: Bool {
        !loadingImages && online && !restoring && active?.archived != true && !sending && !loading && !loadingSpaces && !needsSpace
            && hasInput && (draftImages.isEmpty || imageMode != nil)
    }
    private var key: String {
        active.map { "chat-\($0.id)" } ?? "new-\(project ?? 0)"
    }

    func report(_ error: Error) {
        if api.pipe?.running == false { online = false }
        issue = error.localizedDescription
    }

    private func syncAutomationPermissions() async throws {
        _ = try await api.request("automation/permissions", "PUT", permissions.automationDefaults)
    }
    private static var sentLaunch = false
    private func announceLaunch() async {
        guard !Self.sentLaunch else { return }
        Self.sentLaunch = true
        let date = DateFormatter()
        date.locale = Locale(identifier: "en_US_POSIX")
        date.dateFormat = "yyyyMMdd"
        do {
            _ = try await api.request("automation/open", "POST", ["date": date.string(from: Date())])
        } catch {
            Self.sentLaunch = false
            report(error)
        }
    }

    func connect() async {
        guard !Self.restoringData, !connecting, !closed else { return }
        connecting = true
        defer { connecting = false }
        do {
            if api.pipe?.running != true {
                api.pipe = try service.connect()
                #if DOGO_BRANCHES
                closeSide()
                #endif
            }
            let index: Agents = try await api.read("agents")
            let folders: Projects = try await api.read("projects")
            guard !closed else { return }
            guard let current = index.current else { throw Problem(error: "无法读取 DogO 设置") }
            let policy: Supervision.PolicyStatus? = try? await api.read("supervisor/policy")
            guard !closed else { return }
            schedulingEnabled = policy?.enabled ?? true
            receiver = current
            projects = folders.projects
            try await syncAutomationPermissions()
            guard !closed else { return }
            issue = nil
            let pendingEdits = await restore()
            guard !closed else { return }
            online = true
            listen()
            if pendingEdits { saveSoon() }
            await announceLaunch()
            await refreshModels()
            await refreshSpaces()
            await refreshList()
            monitorTasks()
            if let active { watch(active.id) }
        } catch {
            guard !closed, !Task.isCancelled else { return }
            online = false
            if let problem = error as? Problem, problem.error == Problem.localTimeout {
                issue = "等待本地服务就绪超时，将自动重连。若系统正在询问目录访问权限，请先处理提示。"
            } else {
                report(error)
            }
        }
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

    @discardableResult
    func renameProject(_ id: Int, to name: String) async -> Bool {
        do {
            let updated: Project = try await api.read("projects/\(id)", "PUT", ["name": name])
            if let index = projects.firstIndex(where: { $0.id == id }) { projects[index] = updated }
            return true
        } catch { report(error); return false }
    }

    @discardableResult
    func setDefaultWorkspace(_ id: Int, root: String) async -> Bool {
        do {
            let updated: Project = try await api.read("projects/\(id)/default-workspace", "PUT", ["root": root])
            if let index = projects.firstIndex(where: { $0.id == id }) { projects[index] = updated }
            if project == id { await refreshSpaces() }
            saveSoon()
            return true
        } catch { report(error); return false }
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
                select(nil)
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

    func saveSettings(id: Int, revision: Int?, model: String, instructions: String, memory: String,
                   preferences: AssistantPreferences, tools: AssistantTools) async throws -> Agent {
        let encoder = JSONEncoder()
        var body: [String: Any] = ["model": model, "instructions": instructions, "memory": memory]
        body["preferences"] = try JSONSerialization.jsonObject(with: encoder.encode(preferences))
        body["tools"] = try JSONSerialization.jsonObject(with: encoder.encode(tools.editablePolicy))
        if let revision { body["revision"] = revision }
        let saved: Agent = try await api.read("agents/\(id)", "PUT", body)
        receiver = saved
        await refreshReceiver()
        #if DOGO_BRANCHES
        side?.receiver = receiver
        side?.receiverTools = receiverTools
        #endif
        return saved
    }

    func refreshReceiver() async {
        guard let id = receiver?.id, online else { return }
        do {
            let profile: Agent = try await api.read("agents/\(id)")
            let tools: AssistantTools = try await api.read("agents/\(id)/tools")
            guard receiver?.id == id, !Task.isCancelled else { return }
            receiver = profile
            receiverTools = tools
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
        sidebar.reset()
        appliedListVersion = listVersion
        Task { await refreshList() }
    }

    func refreshList() async {
        await loadList(more: false)
    }

    func loadMoreChats() async {
        guard !sidebar.loadingMore, sidebar.next != nil else { return }
        sidebar.loadingMore = true
        defer { sidebar.loadingMore = false }
        await loadList(more: true)
    }

    private func loadList(more: Bool) async {
        guard online, !closed else { return }
        let keyword = search, archived = showingArchive
        let text = keyword.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? ""
        let filter = "all_scopes=true&archived=\(archived)&search=" + text
        guard !more || filter == sidebar.query else { return }
        listVersion += 1
        let version = listVersion
        var groups = more ? sidebar.groups : [:]
        var seen = Set(groups.values.joined().map(\.id))
        var cursor = more ? sidebar.next : nil
        var pages = more ? sidebar.pages : 0
        // 只重读已展开的页，搜索词和归档范围变化时从第一页开始。
        let target = more ? pages + 1 : (filter == sidebar.query ? sidebar.pages : 1)
        do {
            repeat {
                let page = try await api.conversations(filter, after: cursor)
                guard version > appliedListVersion, keyword == search, archived == showingArchive,
                      !Task.isCancelled, !closed else { return }
                for item in page.conversations where seen.insert(item.id).inserted {
                    groups[item.project_id, default: []].append(item)
                }
                cursor = page.next
                pages += 1
            } while cursor != nil && pages < target
            appliedListVersion = version
            sidebar.query = filter
            sidebar.pages = pages
            if sidebar.groups != groups { sidebar.groups = groups }
            if sidebar.next != cursor { sidebar.next = cursor }
            #if DOGO_BRANCHES
            if !more && keyword.isEmpty { await refreshBranchLinks() }
            #endif
        } catch { if version == listVersion && !Task.isCancelled { report(error) } }
    }

    #if DOGO_BRANCHES
    /// 父节点可能不在已加载的页中。正文只需要当前归档范围，完整树再按需读两种范围。
    private func refreshBranchLinks() async {
        branchRevision += 1
        let revision = branchRevision
        guard let current = active, current.branch_group != nil else {
            if !branchChats.isEmpty { branchChats = [] }
            return
        }
        do {
            let peers = try await branchFamily(current, archived: current.archived == true)
            guard revision == branchRevision, active?.id == current.id,
                  active?.branch_group == current.branch_group, active?.project_id == current.project_id,
                  active?.archived == current.archived, !Task.isCancelled, !closed else { return }
            if branchChats != peers { branchChats = peers }
        } catch {
            if revision == branchRevision, active?.id == current.id, !Task.isCancelled, !closed { report(error) }
        }
    }
    #endif

    // activity 只有运行摘要，不能用它替换完整会话。列表尚未刷新时才临时补入新任务。
    func sidebarRows(in folder: Int?, running: [LiveTask]) -> [Chat] {
        var rows = sidebarChats[folder] ?? []
        // 通过项目最近记录或搜索跳到较旧会话时，保留当前行直到分页加载到它。
        if sidebar.next != nil, search.isEmpty, let active, active.project_id == folder,
           (active.archived == true) == showingArchive, !rows.contains(where: { $0.id == active.id }) {
            rows.append(active)
        }
        guard search.isEmpty, !showingArchive, !running.isEmpty else { return rows }
        // 跨项目移动时 activity 可能慢一拍，不能让旧目录再补入同一 ID。
        var seen = Set(sidebarChats.values.joined().map(\.id))
        seen.formUnion(rows.map(\.id))
        var fresh = [Chat]()
        for task in running where task.chat.project_id == folder && seen.insert(task.chat.id).inserted {
            if let active, active.id == task.chat.id {
                if active.project_id == folder && active.archived != true { fresh.append(active) }
            } else {
                fresh.append(task.chat)
            }
        }
        guard !fresh.isEmpty else { return rows }
        var result = rows
        result.insert(contentsOf: fresh, at: rows.prefix { $0.pinned == true }.count)
        return result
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
        var body: [String: Any] = [:]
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
                let last = UserDefaults.standard.integer(forKey: preference("recent", folder))
                var target: Chat?
                if last > 0 {
                    target = try await api.conversations(filter + "&chat_id=\(last)", limit: 1).conversations.first
                }
                if target == nil { target = try await api.conversations(filter, limit: 1).conversations.first }
                guard revision == navigation else { return }
                // 请求在途期间用户可能已收起该项目：此时放弃选择，避免 select() 的 revealProject 又把它展开。
                if let folder, !expansion.ids.contains(folder) { return }
                select(target, project: folder)
            } catch { if navigation == revision { report(error) } }
        }
    }

    func select(_ chat: Chat?, project folderID: Int? = nil) {
        if sending {
            pendingSelection = { [weak self] in self?.select(chat, project: folderID) }
            return
        }
        #if DOGO_BRANCHES
        if side?.sending == true { issue = "请等右栏提交完成再切换会话"; return }
        #endif
        navigation += 1
        #if DOGO_BRANCHES
        pendingForkPosition = nil
        closeSide()
        #endif
        drafts[key] = currentDraft
        watcher?.cancel()
        if let history { rememberPage(history) }
        gap = nil
        earlierRequest = nil
        history = nil
        expandedHistory = false
        draftMode = nil
        active = chat
        loading = chat != nil
        let previousProject = project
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
            sidebar.reset()
            Task { await refreshList() }
        }
        if let chat { watch(chat.id) }
        saveSoon()
    }

    private var expandedHistory = false
    @Published private var earlierRequest: Int?
    var loadingEarlier: Bool { earlierRequest != nil }

    private func fingerprint(_ row: Message) -> Int {
        var hash = Hasher()
        hash.combine(row.role)
        hash.combine(row.content)
        hash.combine(row.images)
        hash.combine(row.trace_id)
        hash.combine(row.steering)
        hash.combine(row.discussions)
        hash.combine(row.discussion_id)
        return hash.finalize()
    }

    // 离开时才定位该行所在的页，滚动过程中只记录 ID。before 取后续整轮的起点，避免切开工具批次。
    private func rememberPage(_ history: History) {
        let chat = history.conversation.id
        bookmarks[chat] = nil
        guard let id = readingPositions[chat],
              let index = history.messages.firstIndex(where: { $0.transcriptID == id }) else { return }
        let tail = history.messages[(index + 1)...]
        var before = tail.lazy.compactMap(\.question_position).prefix(30).last
        if let gap, tail.contains(where: { $0.id == gap.row }) {
            before = min(before ?? gap.lower, gap.lower)
        }
        bookmarks[chat] = Bookmark(id: id, fingerprint: fingerprint(history.messages[index]), before: before)
    }

    // 切回时至多补取一页。重放或编辑可能复用旧位置，正文不符时只展示最新页。
    private func restorePage(_ latest: History) async throws -> History {
        #if DOGO_BRANCHES
        // 用户主动回到分叉点时由 forkTarget 连续翻页，不引入中间缺口。
        if pendingForkPosition != nil { return latest }
        #endif
        let chat = latest.conversation.id
        guard let mark = bookmarks[chat], readingPositions[chat] == mark.id else { return latest }
        if case .turn(let run) = mark.id, latest.progress.turns.contains(where: { $0.id == run }) { return latest }
        if let row = latest.messages.first(where: { $0.transcriptID == mark.id }) {
            if fingerprint(row) != mark.fingerprint { readingPositions[chat] = nil }
            return latest
        }
        guard let upper = latest.earlier, let first = latest.messages.first else {
            readingPositions[chat] = nil
            return latest
        }
        let before = min(upper, mark.before ?? upper)
        let page: History = try await api.read("conversations/\(chat)/messages?limit=30&timeline=true&before=\(before)")
        try Task.checkCancellation()
        guard !closed, active?.id == chat, readingPositions[chat] == mark.id else { return latest }
        guard page.conversation.id == chat, let row = page.messages.first(where: { $0.transcriptID == mark.id }),
              fingerprint(row) == mark.fingerprint else {
            readingPositions[chat] = nil
            return latest
        }
        if before < upper { gap = Gap(lower: before, upper: upper, row: first.id) }
        expandedHistory = true
        var result = latest
        result.messages.insert(contentsOf: page.messages, at: 0)
        result.earlier = page.earlier
        return result
    }

    func loadEarlier(inGap: Bool = false) async {
        guard let chat = active?.id, let cursor = inGap ? gap?.upper : history?.earlier, !loadingEarlier else { return }
        let revision = navigation
        earlierRequest = revision
        defer { if earlierRequest == revision { earlierRequest = nil } }
        do {
            let page: History = try await api.read("conversations/\(chat)/messages?limit=30&timeline=true&before=\(cursor)")
            guard !closed, !Task.isCancelled, revision == navigation, active?.id == chat,
                  page.conversation.id == chat, (page.earlier ?? 0) < cursor, var result = history else { return }
            let existing = Set(result.messages.map(\.id))
            let fresh = page.messages.filter { !existing.contains($0.id) }
            if inGap {
                guard let boundary = gap, boundary.upper == cursor,
                      let index = result.messages.firstIndex(where: { $0.id == boundary.row }) else { return }
                if let next = page.earlier, next > boundary.lower {
                    guard let first = fresh.first else { return }
                    gap = Gap(lower: boundary.lower, upper: next, row: first.id)
                } else { gap = nil }
                result.messages.insert(contentsOf: fresh, at: index)
            } else {
                guard result.earlier == cursor else { return }
                result.messages.insert(contentsOf: fresh, at: 0)
                result.earlier = page.earlier
            }
            expandedHistory = true
            history = result
        } catch { if !closed, !Task.isCancelled, navigation == revision { report(error) } }
    }

    func watch(_ id: Int) {
        guard !closed else { return }
        progressRevision += 1
        watcher?.cancel()
        watcher = Task { [weak self, api] in
            do {
                while !Task.isCancelled {
                    var snapshot: History = try await api.read("conversations/\(id)/messages?limit=30&timeline=true")
                    guard let self, !Task.isCancelled, active?.id == id else { return }
                    if snapshot.conversation.project_id != project {
                        if sending {
                            try await Task.sleep(for: .milliseconds(100))
                            continue
                        }
                        select(snapshot.conversation)
                        return
                    }
                    if active != snapshot.conversation { active = snapshot.conversation }
                    if expandedHistory, let previous = history {
                        snapshot.retainEarlierPages(from: previous)
                        if let gap, !snapshot.messages.contains(where: { $0.id == gap.row }) { self.gap = nil }
                    } else if history == nil {
                        do { snapshot = try await restorePage(snapshot) }
                        catch { if !Task.isCancelled { report(error) } }
                        guard !closed, !Task.isCancelled, active?.id == id else { return }
                    }
                    history = snapshot
                    if loading { loading = false }
                    // 已受理的失败回合属于对话列表，不能覆盖当前草稿、附件或模型选择。
                    if snapshot.progress.turns.isEmpty {
                        await refreshList()
                        return
                    }
                    #if DOGO_BRANCHES
                    // 运行中不会走上面的列表刷新，首次切入也要能立即返回父分支。
                    await refreshBranchLinks()
                    #endif
                    break
                }
                // 有通知时不再额外轮询；通知中断时仍可发现任务结束。
                while !Task.isCancelled {
                    guard let revision = self?.progressRevision else { return }
                    try await Task.sleep(for: .milliseconds(900))
                    if revision == self?.progressRevision { try await self?.refreshProgress(id) }
                }
            } catch {
                if !Task.isCancelled { self?.loading = false; self?.report(error) }
            }
        }
    }

    func insertSkill(_ skill: SkillInfo) {
        if let last = draft.last, !last.isWhitespace { draft.append(" ") }
        draft += "$\(skill.name) "
    }

    func image(chat: Int, id: String, preview: Bool = false) async throws -> Data {
        struct Attachment: Decodable { let data: Data; let total: Int }
        let path = "conversations/\(chat)/images/\(id)?preview=\(preview)"
        var bytes = Data()
        var total: Int?
        repeat {
            try Task.checkCancellation()
            let part: Attachment = try await api.read(path + "&offset=\(bytes.count)")
            guard part.total > 0, part.total <= 8 * 1024 * 1024,
                  total == nil || total == part.total, !part.data.isEmpty,
                  bytes.count + part.data.count <= part.total else {
                throw Problem(error: "图片数据不完整，请重新打开")
            }
            if total == nil { bytes.reserveCapacity(part.total); total = part.total }
            bytes.append(part.data)
        } while bytes.count != total
        return bytes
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
        } catch { report(error) }
    }

    func attach(_ files: [TextAttachment]) throws {
        let next = draftFiles + files
        guard next.count <= 12, (draft + next.map(\.content).joined()).utf8.count <= 62 * 1024 else {
            throw Problem(error: "最多添加 12 个文本文件，文件与草稿合计不超过 62 KiB。")
        }
        draftFiles = next
    }

    private enum LiveAction: String { case steer, discuss }
    private typealias LiveTarget = (run: Int, action: LiveAction)

    // 一条消息可含 8 MiB 图片，Base64 和用于重试去重的 JSON 编码不要占用主线程。
    nonisolated private static func encodeTurn(_ body: [String: Any], images: [Data], target: LiveTarget?) async throws -> ([String: Any], Data) {
        var request = body
        if !images.isEmpty { request["images"] = images.map { $0.base64EncodedString() } }
        var identity: [String: Any] = target.map { ["run_id": $0.run, "body": request] } ?? request
        if target?.action == .discuss { identity["discussion"] = true }
        return (request, try JSONSerialization.data(withJSONObject: identity, options: .sortedKeys))
    }

    private struct Submission {
        let textRevision: Int
        let images: [Data]
        let imageIDs, fileIDs: [UUID]
    }

    private var submission: Submission {
        Submission(textRevision: input.revision, images: draftImages, imageIDs: draftImageIDs, fileIDs: draftFileIDs)
    }

    // 回执只清掉这次送出的内容。用户可能已经重输相同的正文，或在原有附件后追加新附件。
    private func accepted(_ sent: Submission) {
        if input.revision == sent.textRevision { draft = "" }
        if !sent.imageIDs.isEmpty {
            let kept = zip(draftImageIDs, draftImages).filter { !sent.imageIDs.contains($0.0) }
            draftImageIDs = kept.map(\.0)
            draftImages = kept.map(\.1)
        }
        if !sent.fileIDs.isEmpty {
            let kept = zip(draftFileIDs, draftFiles).filter { !sent.fileIDs.contains($0.0) }
            draftFileIDs = kept.map(\.0)
            draftFiles = kept.map(\.1)
        }
        shareImagesWith = nil
    }

    // 按目标 Run 和操作区分请求。同一段文字的讨论、直接引导、排队发送不能复用编号。
    private func postTurn(_ id: Int, body: [String: Any], sent: Submission, target: LiveTarget? = nil) async throws {
        let (encoded, payload) = try await Self.encodeTurn(body, images: sent.images, target: target)
        guard !closed else { throw CancellationError() }
        if admissions[id]?.payload != payload { admissions[id] = (payload, UUID().uuidString) }
        var request = encoded
        request["request_id"] = admissions[id]?.id
        await saveWindow()
        let path = "conversations/\(id)/turns" + (target.map { "/\($0.run)/\($0.action.rawValue)" } ?? "")
        _ = try await api.request(path, "POST", request)
        admissions[id] = nil
        if active?.id == id { accepted(sent) }
        saveSoon()
    }

    var guidanceTarget: Turn? {
        guard !taskDraft.custom, let turn = history?.progress.turns.first, turn.acceptsGuidance else { return nil }
        if !draftImages.isEmpty && !models.contains(where: { $0.id == turn.executionModel && $0.image_mode != nil }) { return nil }
        return turn
    }
    /// 显式 false 表示调度暂不接收讨论，仍然保留讨论入口，避免把回车改投到直接引导。
    var discussionTarget: Turn? {
        guard !taskDraft.custom, draftImages.isEmpty, let turn = history?.progress.turns.first,
              turn.status == "running", turn.can_discuss != nil else { return nil }
        return turn
    }
    /// 运行中的回合。权限切换作用于它，不要求它接受引导。
    var runningPermissionTarget: Turn? {
        guard let turn = history?.progress.turns.first, turn.status == "running" else { return nil }
        return turn
    }
    private var canSendDuringRun: Bool {
        !loadingImages && online && !restoring && active?.archived != true && !sending && !loading && hasInput
    }
    var canSteer: Bool { canSendDuringRun && guidanceTarget != nil }
    var canDiscuss: Bool { canSendDuringRun && discussionTarget?.acceptsDiscussion == true }

    func steer(_ turn: Turn) async { await sendDuringRun(turn, action: .steer) }
    func discuss(_ turn: Turn) async { await sendDuringRun(turn, action: .discuss) }

    private func sendDuringRun(_ turn: Turn, action: LiveAction) async {
        guard let id = active?.id, history?.conversation.id == id, action == .discuss ? canDiscuss : canSteer,
              history?.progress.turns.first?.id == turn.id else { return }
        let text = composedMessage
        if action == .discuss && text.utf8.count > 16 * 1024 {
            issue = "讨论内容超过 16 KiB，请拆分消息或减少附件。"
            return
        }
        guard text.utf8.count <= 64 * 1024 else { issue = "内容过长，请拆分消息或减少附件。"; return }
        let sent = submission
        sending = true
        issue = nil
        defer { finishSubmission() }
        do {
            let body: [String: Any] = ["message": text]
            try await postTurn(id, body: body, sent: sent, target: (turn.id, action))
            guard active?.id == id else { return }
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
        let mode = selection ?? permissions.mode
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

    // 重新生成、回答分支、剪枝共享同一份执行设置。只带入工作目录、模型选择与权限边界，
    // 不复制任务关联、临时完全放行、原对话草稿或历史图片授权。
    func createBranch(_ source: Chat, request: [String: Any]) async throws -> Chat {
        guard source.id == active?.id, source.project_id == project else {
            throw Problem(error: "已切换会话，请重新选择提问。")
        }
        let space = selectedSpace
        let model = inference
        let missing = missingSpace
        let ceiling = runningPermissionTarget?.permission_mode?.restricted(to: permissionMode) ?? permissionMode
        let branch: Chat = try await api.read("conversations/\(source.id)/fork", "POST", request)
        let latest = permissions.conversations[source.id] ?? permissions.mode
        let inherited = ceiling.restricted(to: latest)
        permissions.conversations[branch.id] = inherited == .full ? permissions.mode.restricted(to: .workspace) : inherited
        drafts["chat-\(branch.id)"] = Draft(text: "", projectID: source.project_id, space: space, missing: missing, inference: model)
        saveSoon()
        return branch
    }

    // 新分支走普通回合入口。原会话草稿由 select 保存，失败时新问题留在分支中。
    func regenerate(source: Chat, question: Message, text: String, grouped: Bool = true) async {
        guard !sending, online, !loadingSpaces, !needsSpace, active?.id == source.id,
              source.project_id == project, let position = question.question_position,
              !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        let space = selectedSpace
        let replayInference = sessionInference
        sending = true
        defer { finishSubmission() }
        do {
            let images = try await loadImages(chat: source.id, ids: question.images)
            var request: [String: Any] = ["branch": grouped, "position": position, "original": question.content]
            if let project { request["project_id"] = project }
            let branch = try await createBranch(source, request: request)
            sending = false
            select(branch)
            guard active?.id == branch.id else { throw Problem(error: "请切换至新分支后再发送。") }
            Task { await refreshList() }
            draft = text
            draftImages = images
            let sent = submission
            sending = true
            var body: [String: Any] = ["message": text, "permission_mode": permissionMode.rawValue]
            if let replayInference { body["inference"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(replayInference)) }
            if let space { body["workspace_id"] = space }
            try await postTurn(branch.id, body: body, sent: sent)
            monitorTasks()
            watch(branch.id)
        } catch { report(error) }
    }

    private func createConversation() async throws {
        var body: [String: Any] = [:]
        if let project { body["project_id"] = project }
        let created: Chat = try await api.read("conversations", "POST", body)
        firstWelcome = false
        drafts[key] = nil
        active = created
        conversationMode = draftMode
        draftMode = nil
        if showingArchive { toggleArchive() }
        revealProject(project)
        let position = chats.prefix { $0.pinned == true }.count
        appliedListVersion = listVersion
        if !chats.contains(where: { $0.id == created.id }) {
            sidebar.groups[project, default: []].insert(created, at: position)
        }
    }

    func submit() async {
        let original = key
        let options = taskDraft
        let sent = submission
        if loadingSpaces {
            let version = navigation, attachments = attachmentRevision
            await fetchingSpaces?.value
            guard key == original, navigation == version, input.revision == sent.textRevision,
                  attachmentRevision == attachments, taskDraft == options else { return }
        }
        guard !closed, canSend else { return }
        let submittedMode = permissionMode
        let text = composedMessage
        guard text.utf8.count <= 64 * 1024 else { issue = "内容过长，请拆分消息或减少附件。"; return }
        sending = true
        issue = nil
        defer { finishSubmission() }
        do {
            var body = try options.fields(previous: previousTask)
            if active == nil { try await createConversation() }
            guard let id = active?.id else { return }
            body["message"] = text
            body["permission_mode"] = submittedMode.restricted(to: permissionMode).rawValue
            if let shareImagesWith, shareImagesWith == selectedModel {
                body["share_images_with"] = shareImagesWith
            }
            if let selectedSpace { body["workspace_id"] = selectedSpace }
            if let inference = sessionInference { body["inference"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(inference)) }
            try await postTurn(id, body: body, sent: sent)
            if taskDraft == options { taskDraft = TaskDraft() }
            monitorTasks()
            loading = true
            watch(id)
        } catch { report(error) }
    }

    /// 恢复会沿用原运行编号。侧栏和聊天卡片共用这道检查，发送时再次确认会话仍然空闲。
    func canResumeRun(_ run: Int) -> Bool {
        guard !closed, online, !loading, !sending, let history,
              active?.id == history.conversation.id, active?.archived != true,
              history.progress.turns.isEmpty, history.successor(of: run) == nil else { return false }
        return history.pausedRun(run)?.resumable ?? true
    }

    func control(_ run: Int, action: String, permission: PermissionMode? = nil, conversation: Int? = nil) async {
        guard !closed, let id = active?.id, conversation == nil || conversation == id else { return }
        if action == "resume" {
            guard canResumeRun(run) else { return }
            sending = true
        }
        defer { if action == "resume" { finishSubmission() } }
        do {
            let body = action == "resume" ? permission.map { ["permission_mode": $0.rawValue] } : nil
            _ = try await api.request("conversations/\(id)/runs/\(run)/\(action)", "POST", body)
            if action == "pause" || action == "cancel" { await api.pipe?.stopComputer(run) }
            guard active?.id == id else { return }
            if action == "resume" { loading = true }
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
            await api.pipe?.stopComputer(turn.id)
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
                        select(nil, project: project)
                    } else {
                        active = updated
                        if updated.archived != true && showingArchive { toggleArchive() }
                    }
                }
            } else {
                _ = try await api.request("conversations/\(chat.id)", "DELETE")
                if active?.id == chat.id { select(nil, project: project) }
                drafts["chat-\(chat.id)"] = nil
                readingPositions[chat.id] = nil
                bookmarks[chat.id] = nil
                permissions.conversations[chat.id] = nil
                admissions[chat.id] = nil
                saveSoon()
            }
            await refreshList()
        } catch { report(error) }
    }
}

// 同一数据目录的窗口共享全局默认设置。会话单独选择的完全放行不写入磁盘。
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
    @Published private(set) var mode: PermissionMode = .workspace
    var automationDefaults: [String: Any] {
        let overrides = Dictionary(uniqueKeysWithValues: conversations.map { (String($0.key), $0.value.rawValue) })
        return ["global": mode.rawValue, "conversations": overrides]
    }
    @Published var conversations = [Int: PermissionMode]() {
        didSet {
            let saved = conversations.filter { $0.value != .full }.map { (String($0.key), $0.value.rawValue) }
            UserDefaults.standard.set(Dictionary(uniqueKeysWithValues: saved), forKey: key + ".chats")
        }
    }

    private init(root: URL) {
        key = "DogO.permissions." + root.standardizedFileURL.path
        if let stored = UserDefaults.standard.dictionary(forKey: key)?["global"] as? String,
           let selected = PermissionMode(rawValue: stored) {
            mode = selected
        }
        let stored = UserDefaults.standard.dictionary(forKey: key + ".chats") as? [String: String] ?? [:]
        for (id, value) in stored {
            if let chat = Int(id), let mode = PermissionMode(rawValue: value), mode != .full { conversations[chat] = mode }
        }
    }
    func setDefault(_ selection: PermissionMode?) {
        mode = selection ?? .workspace
        UserDefaults.standard.set(["global": mode.rawValue], forKey: key)
    }
}

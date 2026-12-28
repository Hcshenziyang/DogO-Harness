import Foundation
import Combine

/// 执行进度来自服务端。关闭编辑台只停止观察，重新打开按来源会话和计划编号接回。
@MainActor
final class ProjectController: ObservableObject {
    let desk: RoomController
    var store: Workspace { desk.store }
    private var api: API { store.api }
    @Published var members: [ProjectMember] = []
    @Published var mode: RoomMode = .discuss
    @Published var freeDiscussion = false
    @Published var goal = ""
    @Published var command = ""
    @Published var acceptance = ""
    @Published var workspace: Int? { didSet { if oldValue != workspace { preview = nil } } }
    @Published var preview: ProjectScope?
    @Published var records: [ProjectHistory.Entry] = []
    @Published var plan: ProjectPlan?
    @Published var reading = RoomReading<Int>()
    @Published var picked: Set<Int> = []
    @Published var changes: [ProjectChanges.File] = []
    @Published var file = ""
    @Published var page = ProjectPage.tasks
    @Published var message: String?
    @Published var busy = false
    @Published var showHistory = false
    @Published var reply = RoomReply()
    private var prepared = false
    private var ticket = 0

    init(desk: RoomController) { self.desk = desk }
    var executing: Bool { desk.area == .execution }
    var title: String { store.projects.first(where: { $0.id == store.project })?.name ?? "当前项目" }
    var root: String? { store.spaces.first { $0.id == workspace }?.root }
    var available: Bool {
        !busy && desk.ready && !desk.starting && desk.current && goal.unicodeScalars.count <= 8000 && !store.loadingSpaces && root != nil &&
        !goal.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
        (2...4).contains(members.count) && members.allSatisfy { member in
            desk.people.contains { $0.id == member.agent } && desk.models.contains { $0.id == member.model }
        }
    }
    var canExecute: Bool {
        available && store.permissionMode != .readOnly && !command.isEmpty && !acceptance.isEmpty &&
        members.allSatisfy { m in m.review_only || (!m.normalized.task.isEmpty && !m.normalized.paths.isEmpty) }
    }
    func endpoint(_ owner: Int) -> String { "plugins/collaboration/sessions/\(owner)/projects" }
    func path(_ p: ProjectPlan) -> String { endpoint(p.owner) + "/" + p.id }
    func addMember() {
        guard members.count < 4 else { return }
        let unused = desk.people.first { a in !members.contains(where: { $0.agent == a.id }) && desk.models.contains { $0.id == a.model } }
        if let a = unused {
            members.append(ProjectMember(RoomSeat(agentID: a.id, name: a.name, model: a.model, modelName: desk.label(for: a.model))))
        } else if var m = members.first {
            m.depends = []; m.task = ""; m.paths = []; m.review_only = false
            members.append(m)
        }
        members[members.count - 2].review_only = false
    }
    func removeMember(_ i: Int) {
        guard members.count > 2 else { return }
        members.remove(at: i)
        for j in members.indices {
            members[j].depends = members[j].depends.filter { $0 != i }.map { $0 > i ? $0 - 1 : $0 }
        }
        preview = nil
    }
    func prepare() async {
        if !prepared && desk.ready {
            members = desk.seats.map(ProjectMember.init)
            workspace = store.selectedSpace
            prepared = true
            await history()
            if let entry = records.first(where: { $0.active && $0.owner == desk.chat?.id }) {
                await open(entry)
            }
        }
    }
    func switchArea(_ area: RoomArea) {
        guard !busy && !desk.starting && !desk.busy else { return }
        if let plan, area != .text && (plan.kind == .research) != (area == .research) { newTask() }
        desk.area = area
    }
    func newTask() {
        ticket += 1
        freeDiscussion = false
        goal = ""; command = ""; acceptance = ""
        members = desk.seats.map(ProjectMember.init)
        plan = nil; preview = nil; changes = []; page = .tasks; reading = RoomReading()
        reply = RoomReply(); message = nil; picked.removeAll(); desk.selected.removeAll()
        workspace = store.selectedSpace
    }
    func history() async {
        guard let project = store.project else { return }
        do {
            var id = desk.chat?.id
            if id == nil {
                let list: Chats = try await api.conversations("project_id=\(project)", limit: 1)
                id = list.conversations.first?.id
            }
            guard let id else { records = []; return }
            let result: ProjectHistory = try await api.read(endpoint(id))
            if project == store.project { records = result.plans }
        } catch { if !Task.isCancelled { message = error.localizedDescription } }
    }
    func refresh(_ p: ProjectPlan) async {
        do {
            let latest: ProjectPlan = try await api.read(path(p))
            guard plan?.id == p.id else { return }
            message = nil
            display(latest)
        } catch { message = error.localizedDescription }
    }

    func open(_ entry: ProjectHistory.Entry) async {
        guard !busy else { return }
        busy = true; showHistory = false; message = nil
        defer { busy = false }
        do {
            let record: ProjectPlan = try await api.read(endpoint(entry.owner) + "/" + entry.id)
            guard record.scope.project == store.project else { throw Problem(error: "已切换项目") }
            desk.area = record.kind == .research ? .research : .execution
            display(record, reset: true)
        } catch { message = error.localizedDescription }
    }
    private func display(_ record: ProjectPlan, reset: Bool = false) {
        if reset {
            ticket += 1; picked.removeAll(); reading = RoomReading()
            page = record.anonymous ? .compare : .tasks
            changes = []; file = ""; reply = RoomReply()
        }
        if record.candidate != plan?.candidate { changes = []; file = "" }
        // 返工会复用节点下标，新一次运行的内容应重新展开。
        let folded = reading.foldedAnswers.filter { i in
            record.nodes.indices.contains(i) && plan?.nodes.indices.contains(i) == true &&
                record.nodes[i].attempt == plan?.nodes[i].attempt && record.nodes[i].run == plan?.nodes[i].run
        }
        if folded != reading.foldedAnswers { reading.foldedAnswers = folded }
        let current = picked.filter { i in
            record.nodes.indices.contains(i) && plan?.nodes.indices.contains(i) == true && record.nodes[i].state == "done" &&
                record.nodes[i].run == plan?.nodes[i].run
        }
        if current != picked { picked = current }
        plan = record
    }

    func showNode(_ index: Int) {
        guard let plan, let group = plan.rounds.first(where: { $0.indices.contains(index) }) else { return }
        reading.reveal(index, group: group.id)
        page = .tasks
    }

    func compare(_ index: Int) {
        reading.comparison = index
        page = .compare
    }

    func ask() async {
        guard let plan, plan.canAsk, reply.valid, reply.target.map(plan.members.indices.contains) ?? true else { return }
        var fields: [String: Any] = ["question":reply.question]
        if let target = reply.target { fields["seat"] = target }
        await action("ask", fields)
    }
    func observe(_ id: String) async {
        let version = ticket
        while !Task.isCancelled, let current = plan, current.id == id, ticket == version {
            do {
                try await Task.sleep(for: .milliseconds(current.phase == .running ? 600 : 3200))
                if busy { continue }
                let latest: ProjectPlan = try await api.read(path(current))
                guard !Task.isCancelled, ticket == version, !busy, plan?.id == id, latest.revision >= (plan?.revision ?? 0) else { continue }
                if latest.revision != current.revision || latest.phase == .running { display(latest) }
                if latest.phase == .applied || latest.phase == .cancelled { break }
            } catch {
                if !Task.isCancelled { message = error.localizedDescription }
                break
            }
        }
    }
    func preflight() async -> Bool {
        guard !busy, let workspace, let first = members.first, let root else { return false }
        busy = true; message = nil; preview = nil
        defer { busy = false }
        do {
            let owner = try await desk.ensureProjectChat(title: goal.isEmpty ? desk.area.rawValue : goal)
            let result: ProjectScope = try await api.read("plugins/collaboration/sessions/\(owner.id)/project-preview","POST",[
                "workspace": workspace, "lead": first.agent, "permission": store.permissionMode.rawValue
            ])
            guard desk.current, root == result.root, self.workspace == workspace else { throw Problem(error: "项目工作目录已变化") }
            preview = result
            return true
        } catch { message = error.localizedDescription; return false }
    }
    func start(_ kind: ProjectKind) async {
        guard available, let scope = preview, let lead = members.first, scope.lead == lead.agent,
              scope.permission == store.permissionMode, scope.workspace == workspace else {
            message = "成员、权限或目录有变化，请重新预检。"
            return
        }
        busy = true; message = nil
        defer { busy = false }
        do {
            var seats = members.map(\.normalized)
            if kind == .research {
                for index in seats.indices {
                    seats[index].paths = []
                    seats[index].depends = []
                    seats[index].review_only = false
                    if mode == .compare { seats[index].task = "" }
                }
            }
            let data: [String:Any] = [
                "id": UUID().uuidString, "goal": goal, "kind": kind.rawValue,
                "mode": kind == .research ? mode.rawValue : "discuss",
                "free_discussion": kind == .research && mode == .discuss && freeDiscussion,
                "workspace": scope.workspace, "version": scope.version, "permission": scope.permission.rawValue,
                "members": try JSONSerialization.jsonObject(with: JSONEncoder().encode(seats)),
                "context": try JSONSerialization.jsonObject(with: JSONEncoder().encode(desk.snippets)),
                "command": kind == .research ? "" : command, "acceptance": kind == .research ? "" : acceptance
            ]
            let task: ProjectPlan = try await api.read(endpoint(scope.owner),"POST",data)
            display(task, reset: true)
            await history()
        } catch { message = error.localizedDescription }
    }
    func action(_ action: String, _ fields: [String: Any] = [:]) async {
        guard let p = plan, !busy else { return }
        busy = true; message = nil
        defer { busy = false }
        do {
            var payload = fields
            payload["action"] = action
            payload["revision"] = p.revision
            let result: ProjectPlan = try await api.read(path(p), "POST", payload)
            display(result)
            if action == "ask" || action == "observe" || action == "summarize" || action == "reveal" {
                if action == "ask" { reply.sent() }
                page = .tasks
                reading.highlight = nil
                if p.nodes.count < result.nodes.count { reading.destination = p.nodes.count }
            } else if action == "retry", let index = fields["index"] as? Int {
                showNode(index)
            }
        } catch {
            message = error.localizedDescription
            if let current: ProjectPlan = try? await api.read(path(p)) { display(current) }
        }
    }
    func apply(_ approved: ProjectPlan) async {
        guard let version = approved.candidate, let p = plan, p.id == approved.id,
              p.revision == approved.revision, p.candidate == version, p.phase == .ready else {
            message = "候选已更新，请重新审阅差异。"
            return
        }
        await action("apply", ["version": version])
    }
    func loadChanges() async {
        guard let p = plan, p.candidate != nil else { return }
        do {
            let data: ProjectChanges = try await api.read(path(p)+"/changes")
            guard plan?.id == p.id && plan?.candidate == data.version else { return }
            changes = data.changes
            if !p.paths.contains(file) { file = p.paths.first ?? "" }
        } catch { message = error.localizedDescription }
    }
    func prepareExecution(_ record: ProjectPlan, reuse: Bool = false) {
        let indices = record.conclusions(picked: picked)
        if !reuse && record.kind == .research && indices.isEmpty {
            message = "请先选用要执行的回答"
            return
        }
        newTask()
        desk.area = reuse && record.kind == .research ? .research : .execution
        members = record.members
        workspace = record.scope.workspace
        goal = record.goal
        if reuse {
            mode = record.mode; acceptance = record.acceptance; command = record.command
            freeDiscussion = record.free_discussion == true
        } else if record.kind == .proposal {
            let raw = record.nodes.first?.answer ?? ""
            if let draft = SuggestedPlan.parse(raw) {
                for (i,t) in draft.tasks.prefix(members.count).enumerated() {
                    members[i].task = t.task
                    members[i].paths = t.paths
                    members[i].depends = Array(Set(t.depends ?? []).filter { $0 >= 0 && $0 < i }).sorted()
                }
                command = draft.command ?? ""; acceptance = draft.acceptance ?? ""
            } else {
                goal += "\n\n计划草稿\n" + raw
                message = "主持人没有给出结构化分工，已保留原文，请手动核对。"
            }
        } else {
            let notes = indices.filter { record.nodes.indices.contains($0) }.map { record.nodes[$0].answer }
            goal += "\n\n选用的研讨结论\n" + notes.joined(separator: "\n\n")
        }
    }
    func bringBack(_ text: String) -> Bool {
        guard let p = plan, store.active?.id == p.owner, !store.sending, !text.isEmpty else {
            message = "请从任务的来源会话带回结论"; return false
        }
        let next = store.draft + (store.draft.isEmpty ? "" : "\n\n") + "【\(p.kind.title)】\n" + text
        guard next.utf8.count + store.draftFiles.reduce(0, { $0 + $1.content.utf8.count }) <= 65536 else {
            message = "当前草稿过长，请复制需要的部分"; return false
        }
        store.draft = next; store.persist()
        return true
    }
}
enum ProjectPage: String, CaseIterable { case tasks = "对话", changes = "变更", checks = "验收", compare = "对照" }

import Foundation

/// 回环模型驱动真实服务和 Swift 控制器。与安装版用户配置、项目及对话完全分开。
@main
struct ProjectRoomTests {
    @MainActor static func settled(_ work: ProjectController) async throws -> ProjectPlan {
        for _ in 0..<180 {
            if let message = work.message { throw Problem(error: message) }
            guard let current = work.plan else { throw Problem(error: "未创建项目任务") }
            if current.phase != .running { return current }
            try await Task.sleep(for: .milliseconds(80))
            await work.refresh(current)
        }
        throw Problem(error: "项目执行超时")
    }

    @MainActor static func main() async throws {
        let env = ProcessInfo.processInfo.environment
        let root = URL(fileURLWithPath: env["DOGO_DATA_DIR"]!)
        let pipe = try HarnessPipe(binary: URL(fileURLWithPath: env["DOGO_TEST_SERVICE"]!), folder: root, config: [:])
        let api = API(pipe: pipe)
        let store = Workspace(api: api, root: root)
        let agents: Agents = try await api.read("agents")
        let projects: Projects = try await api.read("projects")
        let project = projects.projects[0].id
        let chats: Chats = try await api.read("conversations?project_id=\(project)")
        let chat = chats.conversations[0]
        store.online = true; store.agents = agents.agents; store.projects = projects.projects
        store.agent = chat.default_agent_id; store.project = project; store.active = chat
        store.conversationMode = .workspace
        store.draft = "保留旧草稿"
        await store.refreshSpaces()
        let desk = RoomController(store: store)
        await desk.connect()
        let work = ProjectController(desk: desk)
        desk.area = .research
        await work.prepare()
        let second = desk.people.first { $0.name == "second" }!
        work.members[1] = ProjectMember(RoomSeat(agentID: second.id, name: second.name, model: second.model, modelName: second.model))
        work.goal = "查阅项目"
        precondition(work.available && work.members.count == 2)
        let checked = await work.preflight()
        precondition(checked && work.preview?.files == 1)
        await work.start(.research)
        let report = try await settled(work)
        precondition(report.phase == .complete && report.nodes.count == 3 && report.nodes[2].step == .summary)
        precondition(report.nodes[0].answer.hasSuffix("末尾结论"))
        precondition(work.bringBack(report.nodes[2].answer) && store.draft.hasPrefix("保留旧草稿"))
        work.picked = [2]
        work.prepareExecution(report)
        precondition(work.goal.contains("主持人综合全文") && work.plan == nil)
        let prePlan = await work.preflight()
        precondition(prePlan)
        await work.start(.proposal)
        let draft = try await settled(work)
        work.prepareExecution(draft)
        precondition(work.members[1].depends == [0] && work.canExecute)
        precondition(ProjectMember.dependencies(work.members, 1) == [0])
        let preWork = await work.preflight()
        precondition(preWork)
        await work.start(.execution)
        let decision = try await settled(work)
        precondition(decision.phase == .ready && decision.nodes.map(\.step) == [.develop, .develop, .verify, .review])
        await work.loadChanges()
        precondition(work.changes.count == 2)
        let original = root.appendingPathComponent("repo/a.txt")
        let before = try String(contentsOf: original, encoding: .utf8)
        precondition(before == "original")
        let diff = RoomRevision.lineChanges(from: before, to: "alpha")
        precondition(diff.map(\.kind) == [.removed, .added])
        await work.action("ask", ["question":"复核这个版本的依据", "seat":0])
        let discussed = try await settled(work)
        precondition(discussed.phase == .ready && discussed.revision > decision.revision)
        await work.apply(decision)
        precondition(work.message != nil)
        let unchanged = try String(contentsOf: original, encoding: .utf8)
        precondition(unchanged == "original")
        await work.apply(discussed)
        let after = try String(contentsOf: original, encoding: .utf8)
        precondition(work.plan?.phase == .applied && after == "alpha")
        await work.history()
        precondition(work.records.count == 3)
        await work.open(work.records.first { $0.id == report.id }!)
        precondition(work.plan?.phase == .complete && desk.area == .research)
        store.closeWindow()
        await pipe.close()
        print("PASS project desktop research, approved plan, coordinated changes, test, review, writeback and reopening")
    }
}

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
        let originalMembers = work.members
        precondition(!work.freeDiscussion)
        work.freeDiscussion = true
        work.goal = "free-round"
        let preview = await work.preflight()
        precondition(preview)
        await work.start(.research)
        let free = try await settled(work)
        precondition(free.phase == .complete && free.free_discussion == true && free.nodes.last?.reason?.contains("上限") == true)
        precondition(free.rounds.map(\.indices) == [[0,1],[2],[3],[4],[5]])
        precondition(free.rounds.prefix(4).allSatisfy { $0.canFold && $0.summarized })
        precondition(free.nodes[0].result?.addressedTo == 1 && free.nodes[2].result?.addressedTo == 0)
        precondition(free.conclusions(picked: [3]) == [3] && free.conclusions(picked: []) == [5])
        work.reading.foldedAnswers = [0, 4]
        await work.refresh(free)
        precondition(work.reading.foldedAnswers == [0, 4])
        work.showNode(4)
        precondition(work.reading.foldedAnswers == [0])
        precondition(work.reading.expanded[4] == true)
        work.reply.text = "free-again"
        await work.ask()
        let next = try await settled(work)
        precondition(next.rounds.suffix(3).map(\.indices) == [[6,7],[8],[9]])
        precondition(next.nodes[8].wave == 1 && next.nodes[8].seat == 0 && next.nodes[9].deps == [6,7,8])
        precondition(next.nodes[9].reason == "没有新的点名问题" && next.nodes[5].reason?.contains("上限") == true)
        work.newTask()
        precondition(work.reading.foldedAnswers.isEmpty)
        precondition(!work.freeDiscussion && work.reading.destination == nil)
        work.members = originalMembers
        work.goal = "查阅项目"
        precondition(work.available && work.members.count == 2)
        let checked = await work.preflight()
        precondition(checked && work.preview?.files == 1)
        await work.start(.research)
        let report = try await settled(work)
        precondition(report.phase == .complete && report.nodes.count == 3 && report.nodes[2].step == .summary)
        let rounds = report.rounds
        precondition(rounds.map(\.indices) == [[0,1],[2]] && rounds[0].canFold && rounds[0].summarized)
        precondition(!work.reading.isOpen(0, canFold: true, summarized: true))
        work.reply.address(0)
        work.showNode(1)
        precondition(work.reading.destination == 1 && work.reading.isOpen(0, canFold: true, summarized: true))
        precondition(work.reply.target == 0 && report.conclusions(picked: []) == [2])
        precondition(report.conclusions(picked: [1,0]) == [0,1])
        precondition(report.nodes[0].answer.hasSuffix("末尾结论"))
        precondition(work.bringBack(report.nodes[2].answer) && store.draft.hasPrefix("保留旧草稿"))
        // 两次同文追问必须分轮。尚未被综合的多人答复不能默认选最后一席带去执行。
        work.reply.target = nil
        for _ in 0..<2 {
            work.reply.text = "继续查阅"
            work.reply.cite("末尾结论")
            await work.ask()
            let more = try await settled(work)
            precondition(more.rounds.last?.indices.count == 2 && more.rounds.last?.summarized == false)
            precondition(more.conclusions(picked: []).isEmpty && work.reply.quote.isEmpty)
            precondition(more.nodes.last?.question == "> 末尾结论\n\n继续查阅")
        }
        let answered = work.plan!
        precondition(answered.rounds.map(\.indices) == [[0,1],[2],[3,4],[5,6]])
        work.compare(3)
        precondition(work.reading.comparison == 3 && work.page == .compare)
        work.showNode(6)
        precondition(work.page == .tasks && work.reading.expanded[5] == true)
        work.picked = [2]
        work.prepareExecution(answered)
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
        precondition(decision.rounds.map(\.indices) == [[0,1],[2],[3]] && !decision.rounds[0].summarized)
        precondition(decision.canAsk && work.reply.target == nil && work.reading.destination == nil)
        await work.loadChanges()
        precondition(work.changes.count == 2)
        let original = root.appendingPathComponent("repo/a.txt")
        let before = try String(contentsOf: original, encoding: .utf8)
        precondition(before == "original")
        let diff = RoomRevision.lineChanges(from: before, to: "alpha")
        precondition(diff.map(\.kind) == [.removed, .added])
        work.reply.address(0)
        work.reply.text = "复核这个版本的依据"
        await work.ask()
        precondition(work.reply.text.isEmpty && work.reading.destination == 4)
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
        precondition(work.records.count == 4)
        await work.open(work.records.first { $0.id == free.id }!)
        precondition(work.plan?.free_discussion == true && work.plan?.nodes.count == 10)
        work.prepareExecution(free, reuse: true)
        precondition(work.freeDiscussion && work.mode == .discuss && desk.area == .research)
        await work.open(work.records.first { $0.id == report.id }!)
        precondition(work.plan?.phase == .complete && desk.area == .research)
        store.closeWindow()
        await pipe.close()
        print("PASS project desktop research, approved plan, coordinated changes, test, review, writeback and reopening")
    }
}

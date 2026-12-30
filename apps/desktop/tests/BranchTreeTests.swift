import SwiftUI

typealias LocalState<Value> = SwiftUI.State<Value>

@main
struct BranchTreeTests {
    // 运行摘要只有会话基本信息。它和已选支线同时出现时，曾导致两个 SwiftUI 行共用同一个 ID。
    static func task(_ id: Int, pending: Bool = false) throws -> LiveTask {
        let json = #"""
            {"id":\#(id),"status":"running","agent_id":1,"pending":\#(pending),
             "chat":{"id":\#(id),"title":"运行摘要","default_agent_id":1}}
            """#
        return try JSONDecoder().decode(LiveTask.self, from: Data(json.utf8))
    }

    static func checkLayout() throws {
        let root = Chat(id: 1, title: "主线", default_agent_id: 1, project_id: nil, branch_group: "A")
        let child = Chat(id: 2, title: "子线", default_agent_id: 1, project_id: nil, branch_group: "A", branch_parent_id: 1)
        let leaf = Chat(id: 3, title: "孙线", default_agent_id: 1, project_id: nil, branch_group: "A", branch_parent_id: 2, pinned: true)
        let plain = Chat(id: 4, title: " \n ", default_agent_id: 1, project_id: nil)
        let other = Chat(id: 5, title: "其他项目", default_agent_id: 1, project_id: 21, branch_group: "A", branch_parent_id: 1)
        let items = [leaf, plain, child, root]
        precondition(plain.displayTitle == "未命名会话")
        precondition(BranchLayout.path(to: leaf, in: items) == [2, 1])
        let expanded = BranchLayout(items, active: 3, archived: false, folded: [])
        precondition(expanded.rows.map(\.id) == [1, 2, 3, 4])
        precondition(expanded.rows.map(\.parentRow) == [nil, 0, 1, nil])
        precondition(expanded.rows.map(\.descendants) == [2, 1, 0, 0])
        let sibling = Chat(id: 6, title: "另一支线", default_agent_id: 1, project_id: nil, branch_group: "A", branch_parent_id: 1)
        let nested = BranchLayout(items + [sibling], active: 6, archived: false, folded: [])
        precondition(nested.rows[2].guides.contains(0) && nested.rows[3].guides.isEmpty)
        var archived = child
        archived.archived = true
        let bridge = BranchLayout([root, archived, leaf], active: root.id, archived: false, folded: [])
        precondition(bridge.rows.map(\.id) == [1, 2, 3])
        let collapsed = try BranchLayout(items, active: 3, archived: false, folded: [1, 2],
                                         running: [task(1), task(3, pending: true)])
        precondition(collapsed.rows.map(\.id) == [1, 4])
        precondition(collapsed.rows[0].onPath && collapsed.rows[0].task?.chat.id == 3)
        let orphan = BranchLayout([leaf, other, root], active: 5, archived: false, folded: [1])
        precondition(orphan.rows.count == 3 && orphan.rows.allSatisfy { $0.depth == 0 })
        precondition(!orphan.rows.first(where: { $0.id == root.id })!.onPath)
        var cycle = root
        cycle.branch_parent_id = leaf.id
        let loop = BranchLayout([cycle, child, leaf], active: leaf.id, archived: false, folded: [])
        precondition(Set(loop.rows.map(\.id)) == [1, 2, 3] && loop.rows.count == 3)
    }

    @MainActor static func checkContinuation(api: API, root: URL) async throws {
        let store = Workspace(api: api, root: root)
        store.online = true
        defer { store.closeWindow() }
        func send(_ text: String) async throws -> TaskSnapshot {
            let before = store.history?.latest_task?.run
            store.draft = text
            await store.submit()
            for _ in 0..<300 {
                if let error = store.issue { throw Problem(error: error) }
                if !store.loading, let current = store.previousTask, current.run != before { return current }
                try await Task.sleep(for: .milliseconds(15))
            }
            throw Problem(error: "未收到任务状态")
        }
        store.conversationMode = .readOnly
        let first = try await send("prepare")
        precondition(first.round == 1 && first.goal == "prepare" && first.permission_mode == .readOnly)
        precondition(first.resources?.model == "lead" && (first.resources?.context_tokens ?? 0) > 0)
        precondition(store.inference == nil)
        store.taskDraft.continuation = .init(first)
        store.taskDraft.correction = true
        store.conversationMode = .workspace
        let second = try await send("adjust")
        precondition(second.id == first.id && second.round == 2 && second.permission_mode == .readOnly)
        precondition(!store.taskDraft.custom && !store.taskDraft.correction)
        let third = try await send("different")
        precondition(third.id != second.id && third.round == 1 && third.permission_mode == .workspace)
        precondition(store.inference == nil && third.resources?.effort == "")
        print("PASS explicit continuation respects prior permission and resets to a fresh task")
    }

    @MainActor static func checkTraceRouting(root: URL) throws {
        let main = Workspace(root: root)
        defer { main.closeWindow() }
        let a = Chat(id: 101, title: "主栏", default_agent_id: 1, project_id: nil, branch_group: "tree")
        let b = Chat(id: 102, title: "右栏", default_agent_id: 1, project_id: nil, branch_group: "tree")
        let c = Chat(id: 103, title: "另一支线", default_agent_id: 1, project_id: nil, branch_group: "tree")
        main.active = a
        try main.openSide(b)
        let owner = main.traceOwner(for: b.id)
        precondition(owner === main.side && owner.active?.id == b.id)
        precondition(main.traceOwner(for: a.id) === main && main.traceOwner(for: nil) === main)
        try main.openSide(c)
        precondition(main.traceOwner(for: b.id) === main && main.traceOwner(for: c.id) === main.side)
        main.closeSide()
        precondition(main.traceOwner(for: c.id) === main)
        try main.openSide(b)
        main.select(b)
        precondition(main.side == nil && main.traceOwner(for: b.id) === main)
        print("PASS trace owner on concurrent branches, replacement, closure and promotion")
    }

    @MainActor static func main() async throws {
        try checkLayout()
        let env = ProcessInfo.processInfo.environment
        let root = URL(fileURLWithPath: env["DOGO_BRANCH_FIXTURE"]!)
        try checkTraceRouting(root: root)
        let binary = URL(fileURLWithPath: env["DOGO_TEST_SERVICE"]!)
        let pipe = try HarnessPipe(binary: binary, folder: root, config: [:])
        let api = API(pipe: pipe)
        let store = Workspace(api: api, root: root)
        store.online = true
        let seed: Chat = try await api.read("conversations", "POST", [:])
        let base = "conversations/\(seed.id)"
        for prompt in ["first", "second"] {
            _ = try await api.request(base + "/turns", "POST", ["message": prompt])
            for _ in 0..<200 {
                let progress: ProgressState = try await api.read(base + "/progress")
                if progress.turns.isEmpty { break }
                try await Task.sleep(for: .milliseconds(30))
            }
        }
        let page: History = try await api.read(base + "/messages?timeline=true")
        precondition(page.messages.count == 4)
        store.select(page.conversation)
        store.draft = "待发送内容"
        store.taskDraft.acceptance = "仅原任务"
        store.conversationMode = .readOnly
        store.inference = Inference(model: "lead")
        let side = try await store.fork(page.conversation, at: page.messages[0], title: "方案 B", prune: false)
        precondition(page.answerAnchors[page.messages[1].id]?.id == page.messages[0].id)
        precondition(page.answerAnchors[page.messages[3].id]?.id == page.messages[2].id)
        precondition(page.questions.first?.position == side.branch_position)
        try store.showFork(side, quote: "> first\n\n")
        precondition(store.side?.active?.id == side.id && store.side?.draft == "> first\n\n")
        precondition(store.side?.permissionMode == .readOnly && store.side?.inference == store.inference)
        precondition(store.side?.taskDraft.custom == false)
        store.side?.inference = nil
        precondition(store.inference == Inference(model: "lead"))
        precondition(store.draft == "待发送内容" && store.active?.id == seed.id)
        store.side?.draft = "支线草稿"
        store.closeSide()
        precondition(store.side == nil)
        try store.openSide(side)
        precondition(store.side?.draft == "支线草稿" && store.side?.inference == nil)
        store.select(side)
        precondition(store.side == nil && store.draft == "支线草稿")
        precondition(store.permissionMode == .readOnly && store.inference == nil)
        await store.refreshList()
        let running = try [task(side.id), task(side.id)]
        let rows = store.sidebarRows(in: nil, running: running)
        precondition(rows.count == 2 && Set(rows.map(\.id)) == [seed.id, side.id])
        precondition(rows.first { $0.id == side.id } == side)
        let activeLayout = BranchLayout(rows, active: side.id, archived: false, folded: [], running: running)
        precondition(activeLayout.rows.map(\.id) == [seed.id, side.id] && activeLayout.rows.last?.task != nil)
        let parent: History = try await api.read(base + "/messages?timeline=true")
        precondition(parent.branchLinks(in: rows, anchors: parent.answerAnchors)[page.messages[1].id] == [side])
        let fork: History = try await api.read("conversations/\(side.id)/messages?timeline=true")
        precondition(fork.sharedPrefix.count == 2 && fork.sharedPrefix.count == fork.messages.count)
        var failed = fork
        let failure = #"{"id":"f:9","role":"user","content":"重试","status":"failed","trace_id":9}"#
        failed.messages.append(try JSONDecoder().decode(Message.self, from: Data(failure.utf8)))
        precondition(failed.sharedPrefix.count == 2 && failed.messages.count == 3)
        store.search = "方案 B"
        await store.refreshList()
        let summary = try task(seed.id)
        precondition(store.sidebarRows(in: nil, running: [summary]).map(\.id) == [side.id])
        store.search = ""
        try await store.returnToParent(side, conclusion: "选择 A")
        precondition(store.inference == Inference(model: "lead"))
        precondition(store.active?.id == seed.id && store.draft == "待发送内容\n\n【分支结论 · 方案 B】\n选择 A")
        precondition(store.taskDraft.acceptance == "仅原任务")
        precondition(store.pendingForkPosition == nil)
        store.select(side)
        precondition(store.draft == "支线草稿")
        try await store.returnToParent(side)
        precondition(store.pendingForkPosition == page.questions.first?.position)
        // 独立窗口手动载入一轮，避免主窗口的历史监听抢先填满整页。
        let paged = Workspace(api: api, root: root)
        paged.active = parent.conversation
        paged.history = try await api.read(base + "/messages?limit=1&timeline=true")
        precondition(paged.history?.earlier != nil)
        let target = await paged.forkTarget(in: seed.id, at: side.branch_position!)
        precondition(target == page.messages.first?.transcriptID)
        paged.active = side
        let stale = await paged.forkTarget(in: seed.id, at: side.branch_position!)
        precondition(stale == nil)
        paged.closeWindow()
        store.conversationMode = .full
        let next = try await store.fork(store.active!, at: page.messages[0], title: "旧讨论", prune: true)
        precondition(store.permissions.conversations[next.id] == .workspace)
        store.conversationMode = .readOnly
        let family = try await store.branchFamily(next)
        precondition(family.count == 3)
        let layout = BranchLayout(family, active: side.id, archived: false, folded: [])
        precondition(layout.rows.map(\.id) == [next.id, side.id] && layout.rows.allSatisfy(\.onPath))
        let all = BranchLayout(family, active: next.id, archived: true, folded: [])
        precondition(all.rows.count == 3 && all.rows[1].chat.archived == true)
        let folded = BranchLayout(family, active: next.id, archived: true, folded: [next.id])
        precondition(folded.rows.map(\.id) == [next.id])
        let old = all.rows[1].chat
        try await store.returnToParent(old, conclusion: "停止尝试")
        precondition(store.active?.id == next.id && store.draft.hasSuffix("停止尝试"))
        precondition(store.permissionMode == .workspace && store.inference?.model == "lead")
        print("PASS branch and prune keep execution settings without full access or task drafts")
        let clean: History = try await api.read("conversations/\(next.id)/messages")
        precondition(clean.messages.count == 2)
        struct Analysis: Decodable { let text: String }
        struct Receipt: Decodable { let run_id: Int }
        func waitFor(_ name: String) async throws {
            let deadline = ContinuousClock.now + .seconds(5)
            while !FileManager.default.fileExists(atPath: root.appendingPathComponent(name).path) {
                guard ContinuousClock.now < deadline else { throw Problem(error: "未进入测试阶段 \(name)") }
                try await Task.sleep(for: .milliseconds(5))
            }
        }
        let turns = "conversations/\(side.id)/turns"
        let receipt: Receipt = try await api.read(turns, "POST", ["message": "hold"])
        try await waitFor("hold-started")
        let busy = Workspace(api: api, root: root)
        busy.online = true
        busy.select(side)
        for _ in 0..<250 where busy.branchChats.isEmpty { try await Task.sleep(for: .milliseconds(10)) }
        precondition(busy.history?.progress.turns.isEmpty == false)
        precondition(Set(busy.branchChats.map(\.id)) == [next.id, side.id])
        busy.closeWindow()
        let analysis = Task { () -> Analysis in
            try await api.read("conversations/\(old.id)/branch-summary", "POST")
        }
        try await waitFor("summary-started")
        let start = ContinuousClock.now
        _ = try await api.request(turns + "/\(receipt.run_id)", "DELETE")
        let elapsed = start.duration(to: .now)
        try Data().write(to: root.appendingPathComponent("release-summary"))
        let result = try await analysis.value
        precondition(result.text.contains("second") && !result.text.contains("first"))
        let comparison: Analysis = try await api.read("conversations/\(next.id)/compare", "POST",
                                                      ["branches": [next.id, old.id]])
        precondition(comparison.text.contains("second") && comparison.text.contains("first"))
        print("PASS Swift branch task receipts, comparison and stop during blocked summary in \(elapsed)")
        store.closeWindow()
        try await checkContinuation(api: api, root: root)
        await pipe.close()
        print("PASS unique running rows, tree navigation, folded activity, search, shared history, paged fork, parallel drafts, pruning and archive")
    }
}

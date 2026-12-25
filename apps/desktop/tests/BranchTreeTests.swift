import SwiftUI

typealias LocalState<Value> = SwiftUI.State<Value>

@main
struct BranchTreeTests {
    @MainActor static func main() async throws {
        let env = ProcessInfo.processInfo.environment
        let root = URL(fileURLWithPath: env["DOGO_BRANCH_FIXTURE"]!)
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
        let side = try await store.fork(page.conversation, at: page.messages[0], title: "方案 B", prune: false)
        precondition(page.answerAnchors[page.messages[1].id]?.id == page.messages[0].id)
        precondition(page.answerAnchors[page.messages[3].id]?.id == page.messages[2].id)
        precondition(page.questions.first?.position == side.branch_position)
        try store.showFork(side, quote: "> first\n\n")
        precondition(store.side?.active?.id == side.id && store.side?.draft == "> first\n\n")
        precondition(store.draft == "待发送内容" && store.active?.id == seed.id)
        store.side?.draft = "支线草稿"
        store.closeSide()
        precondition(store.side == nil)
        try store.openSide(side)
        precondition(store.side?.draft == "支线草稿")
        store.select(side)
        precondition(store.side == nil && store.draft == "支线草稿")
        try await store.returnToParent(side, conclusion: "选择 A")
        precondition(store.active?.id == seed.id && store.draft == "待发送内容\n\n【分支结论 · 方案 B】\n选择 A")
        store.select(side)
        precondition(store.draft == "支线草稿")
        try await store.returnToParent(side)
        let next = try await store.fork(store.active!, at: page.messages[0], title: "旧讨论", prune: true)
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
        let clean: History = try await api.read("conversations/\(next.id)/messages")
        precondition(clean.messages.count == 2)
        store.closeWindow()
        await pipe.close()
        print("PASS answer anchors, parallel drafts, branch navigation, draft handoff, pruning, archived and folded layout")
    }
}

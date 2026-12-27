import Foundation

@main
struct CollaborationTests {
    static func checkRevisions() {
        let phrase = String(repeating: "分支\n", count: 370)
        for (before, after) in [("", "起草"), ("删去", ""), ("一致", "一致"),
                                ("👨‍👩‍👧‍👦 和 🐶", "👨‍👩‍👧‍👦 与 🐱"), ("主线保留", "保留主线"),
                                (phrase + "初稿\r\n", phrase + "修订稿\n"), (phrase + phrase, phrase)] {
            let spans = RoomRevision.changes(from: before, to: after)
            precondition(spans.filter { $0.kind != .added }.map(\.text).joined() == before)
            precondition(spans.filter { $0.kind != .removed }.map(\.text).joined() == after)
        }
        let spans = RoomRevision.changes(from: "保留主线。", to: "保留原主线。")
        precondition(spans.filter { $0.kind == .added }.map(\.text) == ["原"])
        precondition(!spans.contains { $0.kind == .removed })
    }

    @MainActor static func settled(_ desk: RoomController) async throws -> RoomRecord {
        for _ in 0..<400 where desk.busy { try await Task.sleep(for: .milliseconds(40)) }
        guard let room = desk.room, !desk.busy else { throw Problem(error: "协作室未按时结束") }
        precondition(desk.issue == nil, desk.issue ?? "")
        return room
    }

    @MainActor static func main() async throws {
        checkRevisions()
        let env = ProcessInfo.processInfo.environment
        let root = URL(fileURLWithPath: env["DOGO_DATA_DIR"]!)
        let pipe = try HarnessPipe(binary: URL(fileURLWithPath: env["DOGO_TEST_SERVICE"]!), folder: root, config: [:])
        let api = API(pipe: pipe)
        let other: Agent = try await api.read("agents", "POST", ["name": "审阅助手", "model": "second"])
        let store = Workspace(api: api, root: root)
        let all: Agents = try await api.read("agents")
        store.agents = all.agents
        store.agent = all.default_agent_id
        store.online = true
        store.draft = "原有草稿"
        let desk = RoomController(store: store)
        await desk.connect()
        precondition(desk.ready && !desk.canStart && desk.seats.count == 2)
        desk.applySeat(desk.replacingAgent(other.id, in: desk.seats[1]), at: 1)
        let originalSeats = desk.seats
        var reviewer = originalSeats[1]
        reviewer.perspective = "复核证据"
        desk.applySeat(reviewer, at: 0)
        precondition(desk.seats.map(\.id) == originalSeats.reversed().map(\.id))
        precondition(desk.seats[0].model == reviewer.model && desk.seats[0].role(.relay, 0) == "复核证据")
        precondition(desk.seats[1].role(.relay, 1) == "第 1 次审稿")
        let suggestion = desk.suggestedSeat()!
        precondition(desk.seats.count == 2)
        desk.applySeat(suggestion, at: 1)
        precondition(desk.seats[1].id == suggestion.id && desk.seats.count == 3)
        desk.applySeat(desk.suggestedSeat()!, at: 3)
        precondition(desk.seats.count == 4 && desk.suggestedSeat() == nil)
        desk.seats = originalSeats
        desk.mode = .compare
        desk.question = "independent"
        precondition(desk.canStart)
        await desk.start()
        let first = try await settled(desk)
        desk.applySeat(originalSeats[1], at: 0)
        precondition(desk.seats.map(\.id) == originalSeats.map(\.id))
        precondition(desk.page == .compare && first.members.allSatisfy { $0.perspective.isEmpty })
        precondition(first.anonymous && first.rounds[0].answers.allSatisfy { $0.state == .done && $0.tokens != nil })
        desk.question = "重入不应清空当前讨论"
        precondition(!desk.canStart)
        await desk.start()
        precondition(first.id == desk.room?.id)
        precondition(first.displayName(first.order[0]) == "方案 A")
        desk.focusSeat = 1
        desk.ask(synthesize: true)
        precondition(!desk.busy)
        desk.toggleAuthors()
        precondition(desk.focusSeat == nil && desk.room?.displayName(1) == "审阅助手")
        precondition(Set(first.rounds[0].answers.map(\.text)) == ["lead/independent", "second/independent"])
        desk.adopt("稿子一")
        desk.adopt("稿子二")
        precondition(desk.room?.draft == "稿子一\n\n稿子二")
        desk.undo()
        precondition(desk.room?.draft == "稿子一")
        desk.edit("draft-private-only")
        desk.target = 1
        desk.followUp = "follow-up"
        desk.ask()
        let follow = try await settled(desk)
        precondition(follow.rounds.last?.answers.count == 1 && follow.rounds.last?.answers[0].text == "second/follow-up")
        desk.ask(synthesize: true)
        let synth = try await settled(desk)
        precondition(synth.rounds.count == 3 && synth.rounds.last?.answers[0].seat == 0 && synth.rounds.last?.answers[0].state == .done)
        let original = store.active!
        precondition(first.conversationID == original.id && original.title == "independent")
        let returned = await desk.bringBack()
        precondition(returned && store.draft == "原有草稿\n\n【协作结论】\ndraft-private-only")
        let chatHistory: History = try await api.read("conversations/\(original.id)/messages")
        precondition(chatHistory.messages.isEmpty)
        let unrelated: Chat = try await api.read("conversations", "POST", ["agent_id": other.id])
        store.select(unrelated)
        let secondDesk = RoomController(store: store)
        await secondDesk.connect()
        precondition(secondDesk.history.isEmpty && secondDesk.seats.first?.agentID == other.id)
        let wrong = await desk.bringBack()
        precondition(!wrong && store.draft.isEmpty)
        store.select(original)
        precondition(store.draft.hasSuffix("draft-private-only"))

        await desk.open(nil)
        desk.mode = .relay
        desk.addSeat()
        desk.chooseModel("lead", at: 2)
        desk.question = "relay-test"
        await desk.start()
        desk.stop()
        let instant = try await settled(desk)
        precondition(instant.rounds[0].answers.map(\.state) == [.stopped, .blocked, .blocked])
        desk.retry(round: 0, answer: 0)
        let failed = try await settled(desk)
        precondition(desk.page == .editor)
        precondition(failed.rounds[0].answers.map(\.state) == [.done, .failed, .blocked])
        desk.retry(round: 0, answer: 1)
        let done = try await settled(desk)
        precondition(done.rounds[0].answers.allSatisfy { $0.state == .done })
        precondition(done.rounds[0].answers[1].previous.count == 1)

        await desk.open(nil)
        desk.mode = .discuss
        desk.chooseModel("blocked", at: 1)
        desk.question = "cancel"
        await desk.start()
        for _ in 0..<100 where desk.room?.rounds[0].answers[0].state != .done {
            try await Task.sleep(for: .milliseconds(40))
        }
        desk.stop()
        let stopped = try await settled(desk)
        precondition(stopped.rounds[0].answers[0].state == .done && stopped.rounds[0].answers[1].state == .stopped)
        desk.room?.rounds[0].answers[1].state = .running
        desk.room?.rounds[0].answers[1].text = "已收到的部分文字"
        let persisted = await desk.persist()
        precondition(persisted)
        let reopened = RoomController(store: store)
        await reopened.connect()
        precondition(reopened.history.count == 3)
        await reopened.open(stopped.id)
        let saved = reopened.room!
        precondition(saved.rounds[0].answers[1].state == .stopped && saved.rounds[0].answers[1].text == "已收到的部分文字")
        await reopened.open(first.id)
        precondition(reopened.room?.draft == "draft-private-only" && reopened.room?.rounds.count == 3)
        await reopened.open(done.id)
        precondition(reopened.room?.rounds[0].answers[1].previous.count == 1)
        // 同一讨论在另一窗口先保存后，旧版本不得覆盖新稿。
        let stale = RoomController(store: store)
        await stale.connect()
        await stale.open(done.id)
        reopened.edit("新稿")
        let wrote = await reopened.persist()
        stale.edit("旧稿")
        let overwritten = await stale.persist()
        precondition(wrote && !overwritten && stale.saveFailed)
        stale.discardUnsaved()
        await stale.open(done.id)
        precondition(stale.room?.draft == "新稿" && !stale.saveFailed)
        store.closeWindow()
        await pipe.close()
        print("PASS collaboration desktop")
    }
}

import Foundation
import AVFoundation

@main struct CompanionTests {
    static func require(_ ok: Bool, _ detail: String) throws {
        guard ok else { throw Problem(error: detail) }
    }

    static func checkBook() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("Yuzu-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: root) }
        var b = CompanionBook()
        try require(CompanionBook.explicitNote("请帮我记住，我更喜欢语音。") == "我更喜欢语音", "明确记忆")
        try require(CompanionBook.explicitNote("记住了吗？") == nil, "问句不自动记")
        try require(CompanionBook.suggestedNote("我喜欢橙子") == "我喜欢橙子", "建议")
        try require(CompanionBook.suggestedNote("我喜欢用这个密码") == nil, "拒绝凭据")
        try b.remember("我喜欢橙子")
        try b.remember("我喜欢橙子")
        try require(b.notes.count == 1, "重复记忆")
        for n in 1...14 { try b.remember("读书到第\(n)章") }
        try require(b.relevant(to: "橙子").first == "我喜欢橙子", "相关性优先")
        for n in 1...130 { b.append(.init(kind: .user, text: "我喜欢橙子\(n)")) }
        b.append(.init(kind: .answer, text: "主会话的摘要", shareLabel: "本轮摘录"))
        try require(b.lines.count == CompanionBook.lineLimit && b.context.count == 12, "聊天数量上限")
        try require(!String(describing: b.context).contains("主会话的摘要"), "一次性分享不带入下轮")
        try b.save(at: root)
        var loaded = try CompanionBook.load(at: root)
        try require(loaded.lines == b.lines && loaded.notes == b.notes, "重新载入")
        let mode = try FileManager.default.attributesOfItem(atPath: root.appendingPathComponent("companion.json").path)[.posixPermissions]
        try require(mode as? Int == 0o600, "本机文件权限")
        let id = loaded.notes[0].id
        try loaded.remember("改喝茉莉茶", replacing: id)
        try require(loaded.context.isEmpty && loaded.notes[0].id == id, "更新后不带旧偏好")
        loaded.forget(id)
        try require(!loaded.relevant(to: "茶").contains("改喝茉莉茶"), "忘掉偏好")
        try require(CompanionBrain.visible("<think>未完成") == "", "隐藏未完成分析")
        try require(CompanionBrain.visible("<think>隐藏</think>答复") == "答复", "隐藏分析")
        try require(CompanionBrain.reflection(#"{"reply":"我刚才漏了重点","note":"先回答重点"}"#).note == "先回答重点", "解析复盘")
        try require(CompanionVoicePipe.phrases("先看看。\u{60}\u{60}\u{60}不读这些\u{60}\u{60}\u{60}再回答。").joined() == "先看看。再回答。", "不朗读代码")
        print("PASS memory, context, local storage and speech text")
    }

    @MainActor static func checkScene() throws {
        let before = CompanionScene(project: 2, chat: 4, phase: .working, run: 1)
        let after = CompanionScene(project: 2, chat: 4, last: "reply", phase: .ready)
        try require(after.proposal(after: before, frequency: .rare)?.action == .review, "完成提示")
        try require(after.proposal(after: before, frequency: .muted) == nil, "安静模式")
        try require(after.proposal(after: after, frequency: .normal) == nil, "不重复提示")
        let approval = CompanionScene(project: 2, chat: 4, phase: .approval)
        try require(approval.proposal(after: before, frequency: .normal)?.action == .see, "不能自行审批")
        let moved = CompanionScene(project: 3, chat: 5, phase: .ready)
        try require(moved.proposal(after: after, frequency: .normal)?.action == .plan, "切换项目")
        try require(moved.proposal(after: after, frequency: .rare) == nil, "稀疏模式")
        try require(CompanionController.requestedTask("让 Agent 帮我核对文件") == "帮我核对文件", "交接草稿")
        try require(CompanionController.requestedTask("什么是Agent？") == nil, "不能误触发")
        print("PASS task state, privacy defaults and cue suppression")
    }

    static func checkVoice(_ app: URL) async throws {
        let binary = app.appendingPathComponent("MacOS/CitrusVoice")
        let resources = app.appendingPathComponent("Resources/Companion")
        let phrase = "你好，今天我们来一起做一个计划。"
        let wave = try await CompanionVoicePipe().run(Data(phrase.utf8), args: ["speak", "3", "1.08"],
            directory: resources.appendingPathComponent("Voice"), binary: binary)
        try require(wave.count > 48000 && String(decoding: wave.prefix(4), as: UTF8.self) == "RIFF", "非空合成语音")
        var pcm = Data()
        wave.dropFirst(44).withUnsafeBytes { bytes in
            for sample in bytes.bindMemory(to: Int16.self) {
                var value = Float(sample) / 32768
                withUnsafeBytes(of: &value) { pcm.append(contentsOf: $0) }
            }
        }
        let recognized = try await CompanionVoicePipe().run(pcm, args: ["listen", "24000"],
            directory: resources.appendingPathComponent("Hearing"), binary: binary)
        let result = String(decoding: recognized, as: UTF8.self)
        try require(result.contains("计划") && result.contains("今天"), "离线识别失败 \(result)")
        let silent = CompanionCapture(rate: 16000)
        [Float](repeating: 0, count: 4800).withUnsafeBufferPointer { silent.append($0.baseAddress!, count: $0.count) }
        try require(!silent.meter.heard, "静音误触发")
        [Float](repeating: 0.15, count: 4800).withUnsafeBufferPointer { silent.append($0.baseAddress!, count: $0.count) }
        try require(silent.meter.heard && !silent.finish().isEmpty, "语音检测")
        let pending = Task {
            try await CompanionVoicePipe().run(Data(String(repeating: phrase, count: 6).utf8),
                args: ["speak", "3", "1.08"], directory: resources.appendingPathComponent("Voice"), binary: binary)
        }
        try await Task.sleep(for: .milliseconds(100))
        pending.cancel()
        if case .success = await pending.result { throw Problem(error: "语音未取消") }
        print("PASS local TTS → offline speech recognition, speech detection, cancellation:", result)
    }

    @MainActor static func settled(_ controller: CompanionController) async throws {
        for _ in 0..<1000 where controller.busy { try await Task.sleep(for: .milliseconds(55)) }
        try require(!controller.busy && controller.issue == nil, controller.issue ?? "等待超时")
    }

    @MainActor static func checkApp(_ app: URL, _ root: URL) async throws {
        let pipe = try HarnessPipe(binary: app.appendingPathComponent("MacOS/dogoharness"), folder: root, config: [:])
        let api = API(pipe: pipe)
        let store = Workspace(api: api, root: root)
        let roster: Agents = try await api.read("agents")
        store.agents = roster.agents
        store.agent = roster.default_agent_id
        store.defaultAgent = roster.default_agent_id
        store.online = true
        store.draft = "主对话未发草稿，不能分享"
        let companion = CompanionController(store: store)
        await companion.connect()
        try require(!companion.model.isEmpty, "没有本机模型")
        print("Model:", companion.model, "Agent:", store.receiver?.model ?? "none")
        companion.input = "记住，我喜欢别人叫我海盐"
        companion.submit()
        try require(companion.book.notes.count == 1, "明确记忆没有保存")
        companion.clearHistory()
        companion.input = "我希望你怎么称呼我？请只回答名字。"
        companion.submit()
        try await settled(companion)
        let answer = companion.book.lines.last?.text ?? ""
        print("Recall:", answer)
        try require(answer.contains("海盐"), "未能回忆称呼")
        companion.input = "不对，我还希望你先说结论。"
        companion.submit()
        try await settled(companion)
        try require(companion.book.lines.last?.kind == .thought && companion.book.notes.count == 1, "反馈复盘")
        print("Reflection:", companion.book.lines.last?.text ?? "")
        companion.prepareTask()
        try require(companion.handoff?.text == "", "空白任务不应带入过去的对话")
        companion.show(.talk)
        companion.input = "让 Agent 请只回答：小柚已收到"
        companion.submit()
        try require(companion.handoff?.text == "请只回答：小柚已收到", "提取任务")
        companion.show(.talk)
        try require(companion.input == "让 Agent 请只回答：小柚已收到", "取消后保留输入")
        companion.submit()
        store.managingData = true
        try require(companion.handoff?.matches(store) == false, "数据维护期间不能发送")
        store.managingData = false
        let unsent: Chats = try await api.read("conversations")
        try require(unsent.conversations.isEmpty && store.draft.contains("未发草稿"), "未确认就提交")
        try require(companion.handoff?.manual == false, "应默认为只读")
        await companion.sendTask()
        try require(companion.issue == nil && store.active != nil, companion.issue ?? "没有打开新任务")
        try require(companion.input.isEmpty, "成功后应清空已提交指令")
        let first = store.active!
        for _ in 0..<800 {
            if let h = store.history, h.conversation.id == first.id, h.progress.turns.isEmpty,
               h.messages.last?.role == "assistant" || h.progress.last_failure != nil { break }
            try await Task.sleep(for: .milliseconds(90))
        }
        guard let history = store.history else { throw Problem(error: "任务缺少历史") }
        let publicPair = CompanionScene.excerpt(history) ?? ""
        print("Agent:", publicPair.prefix(300))
        try require(history.progress.last_failure == nil && history.messages.last?.role == "assistant", "真实 Agent 未完成")
        try require(!publicPair.contains("未发草稿") && !publicPair.contains("海盐"), "不应转交主输入框或个人记忆")
        try await Task.sleep(for: .milliseconds(350))
        companion.review()
        try require(companion.preview == publicPair, "需要能预览公开摘录")
        companion.input = "概括一下刚才的结果"
        companion.submit()
        try await settled(companion)
        try require(companion.book.lines.last?.shareLabel != nil, "复盘主会话标记")
        let summary = companion.book.lines.last?.text ?? ""
        print("Shared turn:", summary)
        try require(!summary.contains("海盐") && summary.contains("收到"), "仅凭本次摘录回答")
        var stale = CompanionHandoff(store, text: "已切换，不可发送")
        store.select(nil)
        try require(!stale.matches(store) && store.draft.contains("未发草稿"), "草稿丢失，或串会话")
        do { _ = try await stale.deliver(store); throw Problem(error: "切换后误投递") }
        catch let e as Problem { try require(e.error.contains("已变化"), e.error) }
        let list: Chats = try await api.read("conversations")
        try require(list.conversations.count == 1, "重复提交任务")
        let reopened = CompanionController(store: store)
        try require(reopened.book.notes.count == 1 && reopened.book.lines == companion.book.lines, "重新打开记忆本")
        companion.disconnect()
        store.closeWindow()
        print("PASS live local chat, correction, Agent confirmation, disclosure, stale target and restart")
    }

    @MainActor static func main() async throws {
        try checkBook()
        try checkScene()
        if CommandLine.arguments.count > 1 {
            let app = URL(fileURLWithPath: CommandLine.arguments[1]).appendingPathComponent("Contents")
            try await checkVoice(app)
            if ProcessInfo.processInfo.environment["DOGO_RUN_LOCAL_CHAT"] == "1" {
                let root = URL(fileURLWithPath: ProcessInfo.processInfo.environment["DOGO_DATA_DIR"]!)
                try await checkApp(app, root)
            }
        }
    }
}

import AppKit
import SwiftUI

/// 用真实的 SwiftUI 滚动区和 Markdown 布局验证可见性。窗口不显示，不连接后台。
@main @MainActor
struct TranscriptLayout {
    static func main() async throws {
        _ = NSApplication.shared
        NSApp.setActivationPolicy(.prohibited)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = Workspace(root: root)
        // 归档夹具避免写最近访问的会话偏好。
        let chat = Chat(id: 1, title: "Fixture", default_agent_id: 1, project_id: nil, archived: true)
        store.active = chat
        let host = NSHostingView(rootView: ChatTranscriptView(onEditPrompt: { _ in }, onOpenTrace: { _ in })
            .environmentObject(store))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 795, height: 862),
                              styleMask: .borderless, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = host
        defer { window.close(); store.closeWindow() }
        host.layoutSubtreeIfNeeded()

        func message(_ index: Int, _ role: String, _ text: String) throws -> Message {
            let fields = ["id": "\(role):\(index)", "role": role, "content": text]
            return try JSONDecoder().decode(Message.self, from: JSONSerialization.data(withJSONObject: fields))
        }
        func answer(_ id: Int, _ count: Int) -> String {
            let paragraph = "Paragraph **check** 需要验证的文字，段落内容，选取页面中间某个位置后继续生成。\n\n"
            return "Answer \(id)\n\n" + String(repeating: paragraph, count: count) + "end \(count)"
        }
        var messages = [Message]()
        for i in 1...10 {
            messages.append(try message(i, "user", "heading \(i)"))
            messages.append(try message(i, "assistant", answer(i, i % 3 == 1 ? 40 : i)))
        }
        let turn = Turn(id: 99, agent_id: 1, status: "running", message: "last question")
        var history = History(messages: messages, conversation: chat, progress: ProgressState(turns: [turn], last_failure: nil))
        store.history = history
        try await expect(host, answer: 10, count: 40)

        // 同一运行行增长到超过十屏，再换成审批卡、清空流式稿，最后交付为历史消息。
        for size in [1, 10, 30, 60, 140, 350] {
            history.progress.turns[0].partial = answer(11, size)
            store.history = history
            try await expect(host, answer: 11, count: size)
        }
        window.setContentSize(NSSize(width: 550, height: 862))
        try await expect(host, answer: 11, count: 350)
        history.progress.turns[0].command = try JSONDecoder().decode(ApprovalRequest.self, from: Data(
            #"{"id":4,"kind":"command","command":"pwd","pending":true,"once":true}"#.utf8))
        store.history = history
        try await expect(host, answer: 10, count: 40, bottom: false)
        history.progress.turns = [turn]
        store.history = history
        try await expect(host, answer: 10, count: 40)
        history.messages.append(try message(11, "user", turn.message))
        history.messages.append(try message(11, "assistant", answer(11, 160)))
        history.progress.turns = []
        store.history = history
        try await expect(host, answer: 11, count: 160)

        // 恢复到前面的提问。运行区再次增长时读者应仍停留在原处。
        store.history = nil
        host.layoutSubtreeIfNeeded()
        await Task.yield()
        store.readingPositions[chat.id] = .message("user:9")
        history.progress.turns = [turn]
        store.history = history
        try await expect(host, answer: 9, count: 9, bottom: false)
        history.progress.turns[0].partial = answer(12, 100)
        store.history = history
        try await expect(host, answer: 9, count: 9, bottom: false)
        print("PASS transcript visibility across streaming, resize, approval, delivery and reading restore")

        // 暂停轮留在历史原位。通过执行编号恢复阅读位置，下一轮流式内容不能挤走旧讨论。
        store.history = nil
        host.layoutSubtreeIfNeeded()
        await Task.yield()
        let paused: [String: Any] = [
            "id": 75, "message": "paused question", "unknown": false, "can_resume": true,
            "task": ["id": 75, "run": 75, "round": 1, "goal": "paused question", "status": "paused",
                     "automatic": false, "can_continue": false, "pause_reason": "等待核实目录"],
            "discussions": [["id": 5, "message": "earlier question", "status": "answered", "answer": answer(75, 2)]]
        ]
        let row: [String: Any] = [
            "id": "paused:75", "role": "user", "content": "paused question", "paused_turn": paused
        ]
        history.messages.insert(try JSONDecoder().decode(Message.self,
            from: JSONSerialization.data(withJSONObject: row)), at: 16)
        store.readingPositions[chat.id] = .turn(75)
        store.history = history
        try await expect(host, answer: 75, count: 2, bottom: false)
        history.progress.turns[0].task = try JSONDecoder().decode(TaskSnapshot.self, from: Data(#"""
        {"id":99,"run":99,"round":1,"goal":"继续处理","status":"running","can_continue":false,
         "automatic":false,"continued_from":75}
        """#.utf8))
        store.history?.progress = history.progress
        try await expect(host, answer: 75, count: 2, bottom: false)
        history.progress.turns[0].partial = answer(12, 200)
        store.history = history
        try await expect(host, answer: 75, count: 2, bottom: false)
        print("PASS paused discussion stays visible at its reading anchor while another turn streams")
    }

    private static func expect(_ host: NSView, answer: Int, count: Int, bottom: Bool = true) async throws {
        func visible(_ view: NSView) -> Bool {
            if let text = view as? MarkdownTextView, text.string.hasPrefix("Answer \(answer)\n"),
               text.string.hasSuffix("end \(count)"), text.visibleRect.height > 0 {
                return !bottom || text.visibleRect.maxY >= text.bounds.maxY - 1
            }
            return view.subviews.contains(where: visible)
        }
        // 视图可能仍留在预加载区。必须连续几帧真正出现在可视区内。
        var frames = 0
        let deadline = ContinuousClock.now + .seconds(4)
        while ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(20))
            host.layoutSubtreeIfNeeded()
            frames = visible(host) ? frames + 1 : 0
            if frames == 3 { return }
        }
        throw Problem(error: "未能持续看到回复 \(answer)，段落数 \(count)，要求末尾可见 \(bottom)")
    }
}

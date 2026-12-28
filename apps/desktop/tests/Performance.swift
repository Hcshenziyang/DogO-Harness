import AppKit
import SwiftUI

/// 测量切换到万条历史后首批 Markdown 实际完成布局的时间，不抢前台或访问已安装应用的数据。
@main
@MainActor
struct Performance {
    private static func hasText(_ view: NSView) -> Bool {
        if let text = view as? MarkdownTextView, text.string.contains("long public text") { return true }
        return view.subviews.contains(where: hasText)
    }

    static func main() async throws {
        let env = ProcessInfo.processInfo.environment
        let root = URL(fileURLWithPath: env["DOGO_DATA_DIR"]!, isDirectory: true)
        let binary = URL(fileURLWithPath: env["DOGO_TEST_SERVICE"]!)
        _ = NSApplication.shared
        NSApp.setActivationPolicy(.prohibited)
        let pipe = try HarnessPipe(binary: binary, folder: root, config: [:])
        let api = API(pipe: pipe)
        let store = Workspace(api: api, root: root)
        store.online = true
        let list = try await api.conversations("all_scopes=true&chat_id=1", limit: 1)
        let chat = list.conversations[0]
        let host = NSHostingView(rootView: ChatTranscriptView(onEditPrompt: { _ in }, onOpenTrace: { _ in }).environmentObject(store))
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 910, height: 700),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        let start = ContinuousClock.now
        store.select(chat)
        while store.history == nil || !hasText(host) {
            guard ContinuousClock.now < start + .seconds(6) else {
                throw Problem(error: store.issue ?? "未观察到真实聊天正文布局")
            }
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(2))
        }
        let elapsed = start.duration(to: .now)
        precondition(store.history?.messages.count == 60 && store.history?.earlier == 9940)
        print("SwiftUI first Markdown layout \(elapsed)")
        try await Task.sleep(for: .milliseconds(100))
        await store.loadEarlier()
        precondition(store.history?.messages.count == 120)
        await store.refreshList()
        precondition(store.sidebar.groups.values.joined().count == 80)
        await store.loadMoreChats()
        let ids = store.sidebar.groups.values.joined().map(\.id)
        precondition(ids.count == 160 && Set(ids).count == 160)
        var updates = 0
        let observer = store.objectWillChange.sink { updates += 1 }
        store.search = "查无此词"
        await store.refreshList()
        precondition(store.sidebar.groups.isEmpty && store.sidebar.next == nil)
        observer.cancel()
        print("Sidebar search Workspace publications \(updates)")
        precondition(updates == 0)
        let runs: RunHistory = try await api.read("conversations/1/runs?limit=40")
        precondition(runs.runs.count == 20 && runs.earlier_run == runs.runs.first?.id)
        let image = try await store.image(chat: 1, id: String(repeating: "a", count: 64))
        precondition(image.count == 8 * 1024 * 1024)
        window.close()
        store.closeWindow()
        await pipe.close()
        let markdown = String(repeating: "### **标题**\n\n- 需要验证的文字和一些行内代码 \u{60}value\u{60}，包含链接 [站点](https://example.org)\n\n", count: 180)
        var times = [Duration]()
        for _ in 0..<30 {
            let start = ContinuousClock.now
            let blocks = await MarkdownEngine.shared.parse(markdown)
            precondition(blocks.count >= 300)
            times.append(start.duration(to: .now))
        }
        print("Markdown \(markdown.utf8.count) bytes, first \(times[0]), P95 \(times.sorted()[28])")
    }
}

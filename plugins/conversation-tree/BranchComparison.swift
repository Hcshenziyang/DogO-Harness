import SwiftUI

struct BranchComparison: View {
    @EnvironmentObject var store: Workspace
    @Environment(\.dismiss) private var dismiss
    let chat: Chat
    let family: [Chat]
    let closeTree: () -> Void
    @LocalState private var ids = Set<Int>()
    @LocalState private var analysis = 0
    @LocalState private var result = ""
    @LocalState private var busy = false
    @LocalState private var issue: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("对比与综合").font(.headline)
            Text("选择 2–4 条讨论。主线使用公开正文，支线只比较分叉后的正文。综合分析将这些文字发送给默认模型，不执行工具。")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            ScrollView {
                LazyVStack(alignment: .leading) {
                    ForEach(family) { item in
                        Toggle("#\(item.id) · \(item.title)\(item.archived == true ? "（归档）" : "")", isOn: Binding(
                            get: { ids.contains(item.id) }, set: { value in
                                if value { ids.insert(item.id) } else { ids.remove(item.id) }
                                result = ""; issue = nil
                            }))
                            .disabled(busy || (!ids.contains(item.id) && ids.count == 4))
                    }
                }
            }.frame(height: 94)
            HStack(alignment: .top) {
                ForEach(family.filter { ids.contains($0.id) }) { item in
                    ComparisonColumn(chat: item)
                }
            }.frame(maxHeight: .infinity)
            if !result.isEmpty { TextEditor(text: $result).font(.body).frame(height: 132) }
            if let issue { Text(issue).foregroundStyle(Color.statusDanger) }
            HStack {
                Button("关闭") { dismiss() }
                Spacer()
                if busy { ProgressView().controlSize(.small) }
                Button("综合分析") { analysis += 1 }.disabled(ids.count < 2 || busy)
                Button("追加到当前草稿") {
                    store.draft += (store.draft.isEmpty ? "" : "\n\n") + "【分支综合】\n" + result
                    store.saveSoon()
                    dismiss(); closeTree()
                }.disabled(busy || result.isEmpty || store.active?.id != chat.id || chat.archived == true || store.sending)
            }
        }
        .onAppear { ids = [chat.id] }
        .task(id: analysis) { if analysis > 0 { await compare() } }
        .padding(20).frame(width: 760, height: 600)
    }

    private func compare() async {
        struct Response: Decodable { let text: String }
        busy = true; issue = nil
        defer { busy = false }
        do {
            let response: Response = try await store.api.read("conversations/\(chat.id)/compare", "POST", ["branches": ids.sorted()])
            if !Task.isCancelled { result = response.text }
        } catch { if !Task.isCancelled { issue = error.localizedDescription } }
    }
}

private struct ComparisonColumn: View {
    @EnvironmentObject var store: Workspace
    let chat: Chat
    @LocalState private var preview = "加载中…"
    var body: some View {
        VStack(alignment: .leading) {
            Text("#\(chat.id) · 最近消息").font(.caption.bold())
            ScrollView {
                Text(verbatim: preview).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(8).frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color.secondary.opacity(0.07), in: RoundedRectangle(cornerRadius: 8))
        .task(id: chat.id) {
            do {
                let page: History = try await store.api.read("conversations/\(chat.id)/messages?limit=16")
                preview = page.messages.filter { $0.result == nil && !$0.content.isEmpty }.map {
                    ($0.role == "user" ? "提问 · " : "回答 · ") + $0.content
                }.joined(separator: "\n\n")
            } catch { preview = error.localizedDescription }
        }
    }
}

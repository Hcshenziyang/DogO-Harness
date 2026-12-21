import SwiftUI

struct ReplayQuestion: Identifiable {
    let id = UUID()
    let chat: Chat
    let message: Message
    let executor: Int
    let editing: Bool
}

struct ReplaySheet: View {
    let item: ReplayQuestion
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var text = ""
    @LocalState private var independent = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(item.editing ? "编辑提问并重新生成" : "重新生成回答").font(.title2.bold())
            if let images = item.message.images {
                HistoryImages(chat: item.chat.id, ids: images)
            }
            if item.editing {
                TextEditor(text: $text).font(.body).padding(6)
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color.hairline))
                    .frame(height: 150)
            } else {
                ScrollView { Text(item.message.content).frame(maxWidth: .infinity, alignment: .leading) }
                    .frame(maxHeight: 128)
            }
            let name = store.agents.first { $0.id == item.executor }?.name ?? "助手不可用"
            Toggle("另存为独立会话", isOn: $independent)
            Text("由 \(name) 从这条提问开始重新回答，工具可能再次执行。原对话保留。" + (independent ? "" : "可在标题下方切换分支。"))
            Text(store.spaces.first { $0.id == store.selectedSpace }?.root ?? "使用默认工作目录")
                .font(.caption).foregroundStyle(Color.inkSecondary).textSelection(.enabled)
            HStack {
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(independent ? "新建会话并生成" : "在此生成分支") {
                    dismiss()
                    Task { await store.regenerate(source: item.chat, question: item.message, text: text, executor: item.executor, grouped: !independent) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(!store.online || store.sending || store.needsSpace || store.loadingSpaces ||
                          store.active?.id != item.chat.id || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ||
                          !store.agents.contains { $0.id == item.executor })
            }
        }
        .padding(24).frame(width: 500)
        .onAppear { text = item.message.content }
    }
}

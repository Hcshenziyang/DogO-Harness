import SwiftUI

/// Keep the normal transcript inexpensive. Only an open disclosure fetches attempts.
struct CollaborationCard: View {
    let chat: Int
    let summary: Collaboration
    @EnvironmentObject private var store: Workspace
    @LocalState private var expanded = false
    @LocalState private var savingWorkflow = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Button {
                    withAnimation(.easeInOut(duration: 0.15)) { expanded.toggle() }
                } label: {
                    HStack(spacing: 9) {
                        Image(systemName: "person.2").foregroundStyle(Color.clay)
                        Text(summary.title).fontWeight(.medium)
                        ProgressView(value: Double(summary.done), total: Double(summary.total))
                            .frame(maxWidth: 100).tint(.clay).controlSize(.small).accessibilityHidden(true)
                        Text("\(summary.done)/\(summary.total)").monospacedDigit().foregroundStyle(.secondary)
                        Image(systemName: "chevron.right").font(.caption.bold()).foregroundStyle(.secondary)
                            .rotationEffect(.degrees(expanded ? 90 : 0))
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain)
                    .accessibilityLabel("\(summary.title)，\(summary.done)/\(summary.total)")
                    .accessibilityHint(expanded ? "收起协作详情" : "展开协作详情")
                Spacer()
                if summary.live {
                    Button("暂停") { Task { await store.control(summary.id, action:"pause") } }
                        .disabled(summary.pausing == true).help("在下一步暂停")
                    if let turn = store.history?.progress.turns.first(where:{ $0.id == summary.id }) {
                        Button("停止", role: .destructive) { Task { await store.stop(turn) } }
                    }
                } else if summary.canResume {
                    Button(summary.status == "paused" ? "继续" : "重试") {
                        Task { await store.control(summary.id, action:"resume") }
                    }
                    Menu("追加步数") {
                        ForEach([5, 10, 30, 60], id:\.self) { n in
                            Button("追加 \(n) 步并继续") { Task { await store.control(summary.id,action:"resume",steps:n) } }
                        }
                    }.fixedSize()
                }
            }
            if summary.unknown == true {
                Text("有操作结果未知，已暂停重放。请先核对会话执行记录。").foregroundStyle(Color.clay)
            } else if let error = summary.error, summary.status != "paused" {
                Text(verbatim: error).lineLimit(expanded ? nil : 2).textSelection(.enabled).foregroundStyle(Color.clay)
            }
            if expanded {
                TaskGraphView(api: store.api, chat: chat, run: summary.id, live: summary.live, inline: true,
                              canRework: summary.canResume)
                if summary.status == "succeeded" && store.selectedSpace != nil {
                    Button("保存为流程技能", systemImage: "book.closed") { savingWorkflow = true }
                        .help("先检查分工、依赖和验收条件，确认后才会安装")
                }
                if summary.changes == true {
                    ChangeSelection(api: store.api, path: "conversations/\(chat)/runs/\(summary.id)/changes")
                }
            }
        }
        .font(.callout).controlSize(.small).padding(12)
        .background(.white, in: RoundedRectangle(cornerRadius: 12))
        .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.mist))
        .sheet(isPresented: $savingWorkflow) {
            SkillManager(source: "conversations/\(chat)/runs/\(summary.id)/skill?format=workflow")
        }
        .onChange(of: summary.question, initial: true) { _, asking in
            if asking == true && summary.live { expanded = true }
        }
    }
}

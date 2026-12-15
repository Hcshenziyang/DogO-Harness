import SwiftUI

struct ProjectNotes: View {
    let project: Int
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var text = ""
    @LocalState private var revision: Int?
    @LocalState private var preview = false
    @LocalState private var issue: String?
    private var path: String { "projects/\(project)/notes" }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("项目笔记").font(.title2.bold())
            Text("仅供本项目中已开启「读取项目笔记」并具备读取权限的助手使用。内容将随请求发送给相应模型，请勿记录密钥。")
                .font(.callout).foregroundStyle(.secondary)
            if preview {
                ScrollView { MarkdownText(source: text).frame(maxWidth: .infinity, alignment: .leading) }
            } else {
                TextEditor(text: $text).font(.body.monospaced())
            }
            if let issue { Text(issue).foregroundStyle(.red) }
            HStack {
                Toggle("Markdown 预览", isOn: $preview)
                Spacer()
                Text("\(text.utf8.count) / 16384").monospacedDigit()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("保存") {
                    Task {
                        do {
                            _ = try await store.api.request(path,"PUT",["body":text,"revision":revision ?? -1])
                            dismiss()
                        } catch { issue = error.localizedDescription }
                    }
                }.keyboardShortcut(.defaultAction).disabled(revision == nil || text.utf8.count > 16384)
            }
        }.padding(24).frame(width: 640,height: 480)
        .task {
            struct Note: Decodable { let body: String, revision: Int }
            do {
                let note: Note = try await store.api.read(path)
                text = note.body; revision = note.revision
            } catch { issue = error.localizedDescription }
        }
    }
}

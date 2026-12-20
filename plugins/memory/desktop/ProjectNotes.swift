import SwiftUI

struct ProjectNotes: View {
    let project: Int
    @Bindable var draft: NoteDraft
    @EnvironmentObject private var store: Workspace
    @LocalState private var preview = false
    @LocalState private var savedBanner = false
    @LocalState private var issue: String?
    @LocalState private var reload = false
    private var path: String { "projects/\(project)/notes" }
    private struct Note: Decodable { let body: String, revision: Int }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(store.folder?.name ?? "项目笔记").font(.headline).lineLimit(1)
                Spacer()
                if draft.changed { StatusPill(text: "未保存", tint: .clay) }
                Button("重新载入") {
                    if draft.changed { reload = true } else { Task { await load() } }
                }.buttonStyle(SoftPillStyle()).disabled(draft.saving)
            }
            Text("仅供本项目中已开启「读取项目笔记」并具备读取权限的助手使用。内容将随请求发送给相应模型，请勿记录密钥。")
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)

            if preview {
                ScrollView {
                    MarkdownText(source: draft.text.isEmpty ? "（暂无内容）" : draft.text, showFooter: false)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                }
                .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))
            } else {
                TextEditor(text: $draft.text)
                    .disabled(draft.revision == nil || draft.saving)
                    .font(.system(size: 13.5, design: .monospaced))
                    .padding(10)
                    .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))
            }

            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger)
            }

            HStack {
                Toggle("Markdown 预览", isOn: $preview).toggleStyle(.button).controlSize(.small)
                Spacer()
                if savedBanner && !draft.changed {
                    StatusPill(text: "已保存", tint: .statusSuccess, icon: "checkmark")
                }
                Text("\(draft.text.utf8.count) / 16384")
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(draft.text.utf8.count > 16384 ? Color.statusDanger : Color.inkSecondary)
                Button("保存") { Task { await save() } }
                    .buttonStyle(.borderedProminent)
                    .keyboardShortcut("s", modifiers: .command)
                    .disabled(draft.saving || draft.revision == nil || !draft.changed || draft.text.utf8.count > 16384)
            }
        }
        .background(Color.paper)
        .task(id: project) { await load() }
        .alert("放弃笔记修改并重新载入？", isPresented: $reload) {
            Button("继续编辑", role: .cancel) {}
            Button("重新载入", role: .destructive) { Task { await load(replace: true) } }
        }
    }

    private func load(replace: Bool = false) async {
        guard !draft.saving else { return }
        let originalRevision = draft.revision
        let originalText = draft.text
        do {
            let note: Note = try await store.api.read(path)
            guard !Task.isCancelled, !draft.saving, draft.revision == originalRevision else { return }
            let applied = draft.refresh(body: note.body, revision: note.revision,
                                        replacingEdits: replace && draft.text == originalText)
            issue = applied ? nil : "项目笔记已在别处更新。已保留草稿，请先复制需要的内容再重新载入。"
        } catch { if !Task.isCancelled { issue = error.localizedDescription } }
    }

    private func save() async {
        guard let revision = draft.revision, !draft.saving else { return }
        draft.saving = true
        defer { draft.saving = false }
        do {
            let updated: Note = try await store.api.read(path, "PUT", ["body": draft.text, "revision": revision])
            draft.text = updated.body
            draft.saved(body: updated.body, revision: updated.revision)
            issue = nil
            savedBanner = true
            Task { try? await Task.sleep(for: .seconds(1.5)); savedBanner = false }
        } catch { issue = error.localizedDescription }
    }
}

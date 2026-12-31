import SwiftUI

struct CapabilityConfig: Decodable {
    let path: String
    let warning: String?
    let rules: Int
}

struct CapabilityConfigEditor: View {
    private struct Document: Decodable {
        let path, content: String
        let exists: Bool
    }

    let onSave: (CapabilityConfig) -> Void
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var document: Document?
    @LocalState private var draft = ""
    @LocalState private var loading = true
    @LocalState private var saving = false
    @LocalState private var issue: String?
    @LocalState private var discard: DiscardRequest?

    private var edited: Bool {
        document.map { !draft.utf8.elementsEqual($0.content.utf8) } ?? false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            SectionHeading(title: "编辑模型能力配置", subtitle: "直接在 DogO 中编辑 JSON。保存前会校验规则，保存后立即生效。")
            if let document {
                Text(verbatim: document.path).font(.caption.monospaced())
                    .foregroundStyle(Color.inkSecondary).textSelection(.enabled)
                    .lineLimit(2).truncationMode(.middle).help(document.path)
                if !document.exists {
                    Text("当前显示内置规则；保存后会在此路径创建配置文件。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }
            if loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if document != nil {
                TextEditor(text: $draft)
                    .font(.system(.body, design: .monospaced))
                    .padding(8)
                    .scrollContentBackground(.hidden)
                    .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))
                    .accessibilityLabel("模型能力 JSON")
                    .disabled(saving)
            } else {
                Spacer(minLength: 0)
            }
            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled)
            }
            HStack {
                Button("重新读取") { $discard.check(edited) { Task { await load() } } }
                    .buttonStyle(SoftPillStyle())
                    .disabled(loading || saving || !store.online)
                Spacer()
                if saving { ProgressView().controlSize(.small) }
                Button("取消") { $discard.check(edited) { dismiss() } }
                    .buttonStyle(SoftPillStyle())
                    .keyboardShortcut(.cancelAction)
                    .disabled(saving)
                Button("保存并应用") { save() }
                    .buttonStyle(PrimaryPillStyle())
                    .keyboardShortcut("s", modifiers: .command)
                    .disabled(loading || saving || !store.online || !(edited || document?.exists == false))
            }
        }
        .padding(20)
        .frame(width: 640, height: 490)
        .interactiveDismissDisabled(edited || saving)
        .confirmDiscard($discard)
        .task { await load() }
    }

    private func load() async {
        loading = true
        issue = nil
        defer { loading = false }
        do {
            let config: Document = try await store.api.read("model-capabilities/editor")
            document = config
            draft = config.content
        } catch {
            issue = error.localizedDescription
        }
    }

    private func save() {
        guard let document, !saving else { return }
        saving = true
        issue = nil
        Task {
            defer { saving = false }
            do {
                let config: CapabilityConfig = try await store.api.read("model-capabilities", "PUT", [
                    "content": draft, "original": document.content, "exists": document.exists
                ])
                onSave(config)
                dismiss()
            } catch {
                issue = error.localizedDescription
            }
        }
    }
}

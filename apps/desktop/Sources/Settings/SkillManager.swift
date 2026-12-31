import SwiftUI
import UniformTypeIdentifiers

struct SkillManager: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    var global = false
    var existing: String?
    var onClose: (() -> Void)? = nil

    @LocalState private var name = ""
    @LocalState private var text = ""
    @LocalState private var path = ""
    @LocalState private var rev: String?
    @LocalState private var preview = false
    @LocalState private var removing = false
    @LocalState private var problem: String?
    @LocalState private var loading = true
    @LocalState private var importing = false
    @LocalState private var starters: [SkillTemplates.Entry] = []
    @LocalState private var initialText = ""
    @LocalState private var initialName = ""
    @LocalState private var discard: DiscardRequest?
    private var edited: Bool { text != initialText || name != initialName }

    private func close() {
        if let onClose { onClose() } else { dismiss() }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if onClose == nil {
                Text(global ? "全局技能" : "项目技能")
                    .font(.title2.bold())
            }
            Text("保存前请移除敏感信息。DogO 只安装 SKILL.md，不会安装或执行附带脚本。")
                .font(.callout)
                .foregroundStyle(Color.inkSecondary)

            HStack(spacing: 8) {
                TextField("技能名", text: $name)
                    .textFieldStyle(.roundedBorder)
                    .disabled(existing != nil)
                if !starters.isEmpty {
                    Menu("起始模板") {
                        ForEach(starters) { starter in
                            Button(starter.title) { loadTemplate(starter) }
                        }
                    }
                    .buttonStyle(SoftPillStyle())
                    .fixedSize()
                    .disabled(loading || (!text.isEmpty && text != initialText))
                }
                Button("导入 SKILL.md") { importing = true }
                    .buttonStyle(SoftPillStyle())
                Toggle("预览", isOn: $preview).toggleStyle(.button)
            }

            if !preview {
                DisclosureGroup("版本与依赖（可选）") {
                    Text("在文件开头的 --- 区块中，用 version 指定版本，requires 列出依赖，如 base@1.0, check。")
                        .fixedSize(horizontal: false, vertical: true)
                }
                .font(.callout)
                .foregroundStyle(Color.inkSecondary)
            }

            if preview {
                ScrollView {
                    MarkdownText(source: text)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                }
                .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))
            } else {
                TextEditor(text: $text)
                    .font(.system(size: 13, design: .monospaced))
                    .padding(10)
                    .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))
            }

            if let problem {
                Text(problem)
                    .font(.callout)
                    .foregroundStyle(Color.statusDanger)
                    .textSelection(.enabled)
            }

            HStack {
                if rev != nil {
                    Button("卸载", role: .destructive) { removing = true }
                        .buttonStyle(SoftPillStyle(tint: .statusDanger))
                }
                Spacer()
                Button("取消") { $discard.check(edited, then: close) }.keyboardShortcut(.cancelAction)
                    .buttonStyle(SoftPillStyle())
                Button(rev == nil ? (global ? "安装到全局" : "安装到当前目录") : "更新") {
                    save(rev == nil ? "install" : "update")
                }
                .buttonStyle(PrimaryPillStyle())
                .keyboardShortcut(.defaultAction)
                .disabled(loading || name.isEmpty || text.isEmpty || path.isEmpty)
            }
        }
        .preference(key: EditedForm.self, value: edited)
        .confirmDiscard($discard)
        .confirmationDialog("卸载技能「\(name)」？其他文件和勾选状态会保留，同名技能重装后可继续使用。", isPresented: $removing) {
            Button("卸载", role: .destructive) { save("remove") }
        }
        .fileImporter(isPresented: $importing, allowedContentTypes: [.plainText, UTType(filenameExtension: "md") ?? .text]) { result in
            do {
                let url = try result.get()
                let access = url.startAccessingSecurityScopedResource()
                defer { if access { url.stopAccessingSecurityScopedResource() } }
                guard (try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? .max) <= 65536 else {
                    throw Problem(error: "SKILL.md 不能超过 64 KiB")
                }
                text = try String(contentsOf: url, encoding: .utf8)
                if name.isEmpty { name = url.deletingLastPathComponent().lastPathComponent }
            } catch { problem = error.localizedDescription }
        }
        .task {
            do {
                if global {
                    path = "skills"
                } else if let pid = store.project, let space = store.selectedSpace {
                    path = "projects/\(pid)/workspaces/\(space)/skills"
                } else { throw Problem(error: "请先选择项目和工作目录") }
                if let existing {
                    let list: SkillCatalog = try await store.api.read(path + "?name=" + existing)
                    guard let item = list.skills.first(where: { $0.name == existing }), let body = item.body else {
                        throw Problem(error: "技能已不存在")
                    }
                    name = item.name; rev = item.revision; text = body
                } else {
                    // 模板损坏时保留手工编辑、导入和安装入口。
                    loading = false
                    let catalog = try SkillTemplates.load(from: Bundle.main.resourceURL)
                    starters = catalog.entries
                    initialText = try catalog.initialEntry.body(from: Bundle.main.resourceURL)
                    if text.isEmpty { text = initialText }
                }
                initialName = name
                initialText = text
                loading = false
            } catch { problem = error.localizedDescription }
        }
    }

    private func loadTemplate(_ starter: SkillTemplates.Entry) {
        do {
            text = try starter.body(from: Bundle.main.resourceURL)
            initialText = text
            if name == initialName {
                name = starter.suggestName == true ? starter.id : ""
                initialName = name
            }
            problem = nil
        } catch { problem = error.localizedDescription }
    }

    private func save(_ action: String) {
        loading = true
        Task {
            defer { loading = false }
            do {
                var body: [String: Any] = ["action": action, "name": name, "body": text]
                body["revision"] = rev
                _ = try await store.api.request(path, "POST", body)
                await store.refreshSkills()
                close()
            } catch { problem = error.localizedDescription }
        }
    }
}

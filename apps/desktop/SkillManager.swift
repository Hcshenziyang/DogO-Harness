import SwiftUI
import UniformTypeIdentifiers

struct SkillManager: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    var global = false
    var source: String?
    var existing: String?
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

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(global ? "全局技能" : source == nil ? "项目技能" : "从成功任务提取技能").font(.title2.bold())
            Text(source?.hasSuffix("format=workflow") == true
                 ? "流程草稿含任务说明、助手名称和验收条件。请移除敏感内容，确认后再安装。执行时会重新检查权限。"
                 : "保存前请核对内容并移除敏感信息。只写入 SKILL.md，附带脚本不会被安装或执行。")
                .foregroundStyle(.secondary)
            HStack {
                TextField("技能名", text: $name).disabled(existing != nil)
                if !starters.isEmpty {
                    Menu("起始模板") {
                        ForEach(starters) { starter in
                            Button(starter.title) { loadTemplate(starter) }
                        }
                    }.fixedSize().disabled(loading || (!text.isEmpty && text != initialText))
                }
                Button("导入 SKILL.md") { importing = true }
                Toggle("预览", isOn: $preview).toggleStyle(.button)
            }
            Text("可在开头的 --- 区块中填写 version 和 requires 字段，依赖格式为 base@1.0, check。")
                .font(.caption).foregroundStyle(.secondary)
            if preview {
                ScrollView { MarkdownText(source: text).frame(maxWidth: .infinity, alignment: .leading) }
            } else {
                TextEditor(text: $text).font(.system(.body,design: .monospaced))
                    .padding(8).overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.secondary.opacity(0.25)))
            }
            if let problem { Text(problem).foregroundStyle(.red).textSelection(.enabled) }
            HStack {
                if rev != nil { Button("卸载", role: .destructive) { removing = true } }
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(rev == nil ? (global ? "安装到全局" : "安装到当前目录") : "更新") { save(rev == nil ? "install" : "update") }
                    .keyboardShortcut(.defaultAction).disabled(loading || name.isEmpty || text.isEmpty || path.isEmpty)
            }
        }
        .padding(24).frame(width: 680, height: 520).textFieldStyle(.roundedBorder)
        .confirmationDialog("卸载 \(name) 的 SKILL.md？保留目录内其他文件及助手的名称绑定，同名重装后会重新生效。", isPresented: $removing) {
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
                if let source {
                    struct Draft: Decodable { let workspace_id: Int?, name: String, body: String }
                    let draft: Draft = try await store.api.read(source)
                    guard draft.workspace_id == store.selectedSpace else { throw Problem(error: "请切回该任务的工作目录") }
                    name = draft.name; text = draft.body
                } else if let existing {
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
                loading = false
            } catch { problem = error.localizedDescription }
        }
    }

    private func loadTemplate(_ starter: SkillTemplates.Entry) {
        do {
            text = try starter.body(from: Bundle.main.resourceURL)
            if name.isEmpty, starter.suggestName == true { name = starter.id }
            problem = nil
        } catch { problem = error.localizedDescription }
    }

    private func save(_ action: String) {
        loading = true
        Task {
            defer { loading = false }
            do {
                var body: [String: Any] = ["action":action,"name":name,"body":text]
                body["revision"] = rev
                _ = try await store.api.request(path, "POST", body)
                await store.refreshSkills()
                dismiss()
            } catch { problem = error.localizedDescription }
        }
    }
}

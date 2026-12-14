import SwiftUI
import UniformTypeIdentifiers

struct SkillManager: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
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

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(source == nil ? "项目技能" : "从成功任务提取技能").font(.title2.bold())
            Text("保存前请核对内容并移除敏感信息。只写入 SKILL.md，附带脚本不会被安装或执行。")
                .foregroundStyle(.secondary)
            HStack {
                TextField("技能名", text: $name).disabled(existing != nil)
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
                Button(rev == nil ? "安装到当前目录" : "更新") { save(rev == nil ? "install" : "update") }
                    .keyboardShortcut(.defaultAction).disabled(loading || name.isEmpty || text.isEmpty || path.isEmpty)
            }
        }
        .padding(24).frame(width: 680, height: 520).textFieldStyle(.roundedBorder)
        .confirmationDialog("卸载 \(name) 的 SKILL.md？该目录的其他文件会保留。", isPresented: $removing) {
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
                guard let pid = store.project, let space = store.selectedSpace else {
                    throw Problem(error: "请先选择项目和工作目录")
                }
                path = "projects/\(pid)/workspaces/\(space)/skills"
                if let source {
                    struct Draft: Decodable { let workspace_id: Int?, name: String, body: String }
                    let draft: Draft = try await store.api.read(source)
                    guard draft.workspace_id == space else { throw Problem(error: "请切回该任务的工作目录") }
                    name = draft.name; text = draft.body
                } else if let existing {
                    let list: SkillCatalog = try await store.api.read(path + "?name=" + existing)
                    guard let item = list.skills.first(where: { $0.name == existing }), let body = item.body else {
                        throw Problem(error: "技能已不存在")
                    }
                    name = item.name; rev = item.revision; text = body
                } else {
                    text = "---\nversion: 1.0.0\ndescription: \nrequires: \n---\n\n# 使用步骤\n"
                }
                loading = false
            } catch { problem = error.localizedDescription }
        }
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

import SwiftUI

/// Shared templates include task instructions and dependencies only. Resolve local identities on import.
struct WorkflowLibrary: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @Binding var stages: [WorkflowStage]
    let members: [Agent]
    var onClose: (() -> Void)? = nil

    @LocalState private var library = [String: String]()
    @LocalState private var title = ""
    @LocalState private var source = ""
    @LocalState private var issue: String?
    @LocalState private var loaded = false
    @LocalState private var originalTitle = ""
    @LocalState private var originalSource = ""
    @LocalState private var discard: DiscardRequest?
    private var edited: Bool { title != originalTitle || source != originalSource }
    private var location: URL { store.service.root.appendingPathComponent("workflows.json") }
    private struct Step: Codable {
        let member: String?, task: String, read_only: Bool
        let parallel: Bool?, depends_on: [Int]?
        let temporary: TemporaryRole?, check: OutputCheck?
    }

    private func close() {
        if let onClose { onClose() } else { dismiss() }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                if onClose == nil {
                    Text("流程模板").font(.title2.bold())
                }
                Text("固定助手按名称匹配，临时角色保留职责、技能和模型。载入后请核对每步的目录和授权。")
                    .font(.callout)
                    .foregroundStyle(Color.inkSecondary)
                Spacer()
                Menu("已保存 · \(library.count)") {
                    ForEach(library.keys.sorted(), id: \.self) { key in
                        Button(key) {
                            $discard.check(edited) {
                                title = key
                                source = library[key] ?? ""
                                originalTitle = title
                                originalSource = source
                                issue = nil
                            }
                        }
                    }
                }
                Button("复制分享") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(source, forType: .string)
                }
                Button("粘贴") { source = NSPasteboard.general.string(forType: .string) ?? "" }
            }

            Text("可选成员  " + (members.isEmpty ? "暂无" : members.map(\.name).joined(separator: "、")))
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)

            TextField("模板名称", text: $title).textFieldStyle(.roundedBorder)

            TextEditor(text: $source)
                .font(.system(size: 12.5, design: .monospaced))
                .padding(8)
                .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))

            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger)
            }

            HStack {
                Button("删除模板", role: .destructive) { save(true) }
                    .disabled(!loaded || library[title] == nil)
                Button(library[title] == nil ? "保存模板" : "更新模板") { save(false) }
                    .disabled(!loaded || title.trimmingCharacters(in: .whitespaces).isEmpty)
                Spacer()
                Button("取消") { $discard.check(edited, then: close) }.keyboardShortcut(.cancelAction)
                Button("载入步骤") {
                    do { stages = try decode(); close() }
                    catch { issue = error.localizedDescription }
                }
                .buttonStyle(.borderedProminent)
                .keyboardShortcut(.defaultAction)
            }
        }
        .preference(key: EditedForm.self, value: edited)
        .confirmDiscard($discard)
        .onAppear {
            do {
                let steps = stages.map { s in
                    Step(member: members.first { $0.id == s.agent_id }?.name, task: s.task, read_only: s.read_only,
                         parallel: s.parallel, depends_on: s.depends_on, temporary: s.temporary, check: s.check)
                }
                let encoder = JSONEncoder()
                encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
                source = String(decoding: try encoder.encode(steps), as: UTF8.self)
                originalSource = source
                if FileManager.default.fileExists(atPath: location.path) {
                    library = try JSONDecoder().decode([String: String].self, from: Data(contentsOf: location))
                }
                loaded = true
            } catch { issue = error.localizedDescription }
        }
    }

    private func decode() throws -> [WorkflowStage] {
        let steps = try JSONDecoder().decode([Step].self, from: Data(source.utf8))
        guard (1...8).contains(steps.count) else { throw Problem(error: "请提供 1 至 8 个步骤") }
        return try steps.enumerated().map { index, step in
            let matching = members.filter { $0.name == step.member }
            let deps = step.depends_on ?? []
            let valid = step.temporary == nil ? matching.count == 1 : step.member == nil
            guard valid, !step.task.trimmingCharacters(in: .whitespaces).isEmpty, step.task.count <= 2000,
                  Set(deps).count == deps.count, deps.allSatisfy({ $0 > 0 && $0 <= index }),
                  step.parallel != true || (index > 0 && step.depends_on == nil)
            else { throw Problem(error: "请检查步骤 \(index + 1) 的成员、任务与依赖") }
            return WorkflowStage(agent_id: matching.first?.id, task: step.task, read_only: step.read_only, parallel: step.parallel, depends_on: step.depends_on, temporary: step.temporary, check: step.check)
        }
    }

    private func save(_ removing: Bool) {
        do {
            var latest = [String: String]()
            if FileManager.default.fileExists(atPath: location.path) {
                latest = try JSONDecoder().decode([String: String].self, from: Data(contentsOf: location))
            }
            guard latest[title] == library[title] else { throw Problem(error: "模板已在其他窗口改变，请重新打开") }
            if !removing { _ = try decode() }
            latest[title] = removing ? nil : source
            try JSONEncoder().encode(latest).write(to: location, options: .atomic)
            library = latest
            originalTitle = title
            originalSource = source
            issue = nil
        } catch { issue = error.localizedDescription }
    }
}

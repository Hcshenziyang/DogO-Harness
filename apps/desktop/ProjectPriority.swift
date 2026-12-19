import SwiftUI
struct ProjectPriority: View {
    let api: API
    let project: Project
    @Environment(\.dismiss) private var dismiss
    @LocalState private var priority: Int?
    @LocalState private var issue: String?
    @LocalState private var saving = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("\(project.name) · 排队优先级").font(.headline).lineLimit(1)
            if let value = Binding($priority) {
                Picker("排队优先级", selection: value) {
                    ForEach(0...5, id: \.self) { Text("\($0)").tag($0) }
                }.labelsHidden().pickerStyle(.segmented).disabled(saving)
                Text("默认 2，数值越大越优先。同一会话仍按提交顺序执行。")
                    .font(.caption).foregroundStyle(Color.inkSecondary).fixedSize(horizontal: false, vertical: true)
                HStack {
                    Spacer()
                    Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                    Button("保存") { Task { await save(value.wrappedValue) } }
                        .buttonStyle(.borderedProminent)
                        .keyboardShortcut(.defaultAction)
                }.disabled(saving)
            } else if issue == nil { ProgressView() }
            if let issue { Text(issue).foregroundStyle(Color.statusDanger) }
        }.padding(16).frame(width: 300)
        .task(id: project.id) {
            struct Settings: Decodable { let priorities: [String: Int] }
            do {
                let result: Settings = try await api.read("tasks?project=\(project.id)")
                priority = result.priorities[String(project.id)] ?? 2
            } catch { issue = error.localizedDescription }
        }
    }

    private func save(_ value: Int) async {
        saving = true
        defer { saving = false }
        do {
            _ = try await api.request("tasks", "PUT", ["project": project.id, "priority": value])
            dismiss()
        } catch { issue = error.localizedDescription }
    }
}

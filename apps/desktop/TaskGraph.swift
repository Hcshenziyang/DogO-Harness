import SwiftUI

struct NodeDependencies: View {
    let count: Int
    @Binding var stage: WorkflowStage
    var body: some View {
        Menu {
            Button("等待全部前序") { stage.depends_on = nil; stage.parallel = false }
            Button("与上一项并行") { stage.depends_on = nil; stage.parallel = true }
            Button("独立启动") { stage.depends_on = []; stage.parallel = false }
            Divider()
            ForEach(1..<(count + 1), id: \.self) { n in
                Toggle("任务 \(n)", isOn: Binding(get: { stage.depends_on?.contains(n) == true }, set: { value in
                    var selected = Set(stage.depends_on ?? [])
                    if value { selected.insert(n) } else { selected.remove(n) }
                    stage.parallel = false
                    stage.depends_on = selected.sorted()
                }))
            }
        } label: {
            if let deps = stage.depends_on {
                Text(deps.isEmpty ? "独立" : "依赖 " + deps.map(String.init).joined(separator: "、"))
            } else { Text(stage.parallel == true ? "与上项并行" : "等待前序") }
        }.fixedSize()
    }
}

private struct Graph: Decodable {
    struct Trace: Decodable {
        let name: String, status: String, kind: String
        let report: String?
    }
    struct Attempt: Decodable, Identifiable {
        let id: Int, attempt: Int, status: String, started: String
        let reason: String?, answer: String?, conversation_id: Int?
        let steps: [Trace]
    }
    struct Node: Decodable, Identifiable {
        let id: Int, revision: Int, attempt: Int, status: String, stage: WorkflowStage
        let dependencies: [Int], waiting_for: [Int], feedback: String
        let reason: String?, question: String?, name: String?, model: String?, promoted_id: Int?
        let skills: Set<String>?
        let history: [Attempt]
    }
    let agent_id: Int, status: String, nodes: [Node]
}

// 让表单自己持有名称。连续切换工作流草稿和角色表单时，
// 文本框与保存按钮必须基于同一份初始值判断，不能依赖父视图的旧快照。
private struct RolePromotion: View {
    let item: Graph.Node
    @LocalState var name: String
    @Binding var busy: Bool
    let save: (String) -> Void
    let cancel: () -> Void

    var body: some View {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        VStack(alignment: .leading, spacing: 12) {
            Text("保存为固定助手").font(.headline)
            TextField("助手名称", text: $name).textFieldStyle(.roundedBorder)
            if let role = item.stage.temporary?.role, !role.isEmpty {
                Text(role).font(.callout.weight(.medium))
            }
            if let model = item.model, !model.isEmpty {
                Text(model).font(.caption).foregroundStyle(Color.inkSecondary)
            }
            Text("保留职责、模型和技能绑定。不会复制对话、私有记忆或工具授权。保存后可在设置中授权读取技能。")
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("取消", action: cancel)
                Button("保存") { save(trimmed) }
                    .buttonStyle(.borderedProminent)
                    .disabled(trimmed.isEmpty)
            }
        }
        .disabled(busy)
        .padding(12)
        .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
    }
}

struct TaskGraphView: View {
    let api: API
    let chat: Int, run: Int, live: Bool
    var inline = false
    var canRework = false
    var readOnly = false
    @EnvironmentObject private var store: Workspace
    @LocalState private var graph: Graph?
    @LocalState private var lead: Agent?
    @LocalState private var issue: String?
    @LocalState private var replies: [Int: String] = [:]
    @LocalState private var selected: Int?
    @LocalState private var editing: WorkflowStage?
    @LocalState private var saving: Graph.Node?
    @LocalState private var busy = false
    private var path: String { "conversations/\(chat)/runs/\(run)/graph" }
    private var prefs: AssistantPreferences { lead?.preferences ?? AssistantPreferences() }
    private var candidates: [Agent] {
        store.agents.filter { $0.id != graph?.agent_id && (prefs.teammates?.contains($0.id) ?? !$0.model.hasPrefix("cli/")) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let graph, !graph.nodes.isEmpty {
                header(graph)
                ForEach(graph.nodes) { item in row(item) }
                if !readOnly, let selected, let draft = editing {
                    editor(Binding(get: { editing ?? draft }, set: { editing = $0 }), selected, graph)
                }
            } else if issue == nil && graph == nil {
                ProgressView().controlSize(.small)
            }
            if let issue { Text(issue).foregroundStyle(Color.clay) }
        }
        .font(.callout)
        .task(id: "\(run)-\(live)") {
            repeat {
                do {
                    let snapshot: Graph = try await api.read(path)
                    try Task.checkCancellation()
                    if !busy { graph = snapshot }
                    if !live || snapshot.status != "running" { break }
                    if lead == nil { lead = try await api.read("agents/\(snapshot.agent_id)") }
                    try await Task.sleep(for: .milliseconds(800))
                } catch { if !Task.isCancelled { issue = error.localizedDescription }; break }
            } while !Task.isCancelled
        }
    }

    @ViewBuilder private func header(_ data: Graph) -> some View {
        HStack {
            let count = data.nodes.filter { $0.stage.temporary != nil }.count
            if !inline { Text("协作详情").fontWeight(.semibold) }
            Text("固定 \(data.nodes.count - count) 步 · 临时 \(count) 步").foregroundStyle(Color.inkSecondary)
            Spacer()
            if !readOnly && live && data.nodes.count < 8 && data.nodes.contains(where: { ["waiting", "running"].contains($0.status) }) {
                Button("追加任务") {
                    selected = data.nodes.count + 1
                    let member = candidates.first?.id
                    editing = WorkflowStage(agent_id: member, task: "", read_only: true,
                                            temporary: member == nil ? TemporaryRole() : nil)
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .disabled(busy || lead == nil || (candidates.isEmpty && !prefs.allow_temporary))
            }
        }
    }

    private func status(_ value: String) -> String {
        ["completed": "完成", "waiting": "待启动", "running": "进行中", "started": "进行中", "blocked": "被阻塞",
         "failed": "失败", "stopped": "已停止", "interrupted": "已中断", "not_executed": "未执行",
         "unknown": "结果未知", "awaiting_approval": "待审批"][value] ?? value
    }

    private func statusTint(_ value: String) -> Color {
        switch value {
        case "completed": return .statusSuccess
        case "failed", "unknown", "interrupted": return .statusDanger
        case "awaiting_approval": return .statusWarning
        case "running", "started": return .clay
        default: return .inkSecondary
        }
    }

    @ViewBuilder private func actions(_ item: Graph.Node) -> some View {
        if readOnly {
            EmptyView()
        } else {
        if live && ["running", "waiting"].contains(item.status) {
            Menu {
                Button("补充说明") { selected = item.id; editing = nil }
                if item.status == "waiting" {
                    Button("调整任务") { selected = item.id; editing = item.stage }
                }
                Button("停止此任务", role: .destructive) { submit("stop", item.id, item.revision) }
            } label: { Image(systemName: "ellipsis.circle") }
                .fixedSize()
                .disabled(busy)
        }
        if canRework && item.attempt > 0 {
            Button("返工") { selected = item.id; editing = nil }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .disabled(busy)
        }
        if item.stage.temporary != nil && item.status == "completed" {
            if item.promoted_id != nil {
                StatusPill(text: "已保存", tint: .statusSuccess, icon: "checkmark")
            } else if saving?.id != item.id && ClientFeatures.isVisible(.experience) {
                Button {
                    saving = item
                } label: {
                    Label("保存为固定助手", systemImage: "person.badge.plus")
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .disabled(busy)
            }
        }
        }
    }

    private func memberLabel(_ stage: WorkflowStage) -> String {
        let name = stage.temporary == nil ? "固定" : "临时"
        if stage.temporary?.independent_review == true { return name + " · 独立审查" }
        if stage.context_only == true || stage.temporary?.context_only == true { return name + " · 仅看交接" }
        return stage.read_only ? name + " · 只读" : name
    }

    private func row(_ item: Graph.Node) -> some View {
        SurfaceCard(padding: 12, radius: 10, background: Color.surfaceMuted) {
            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 8) {
                    Text("#\(item.id)")
                        .font(.caption.monospacedDigit().bold())
                        .foregroundStyle(Color.clay)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Color.claySoft, in: Capsule())

                    Text(item.name ?? item.stage.temporary?.role ?? store.agents.first { $0.id == item.stage.agent_id }?.name ?? "助手")
                        .lineLimit(1)
                        .fontWeight(.semibold)

                    Text(memberLabel(item.stage))
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)

                    Spacer()

                    StatusPill(text: status(item.status), tint: statusTint(item.status))
                    if !readOnly { actions(item) }
                }

                if !readOnly, let saving, saving.id == item.id {
                    RolePromotion(item: saving, name: saving.stage.temporary?.role ?? "", busy: $busy,
                                  save: { promote(saving, name: $0) }, cancel: { self.saving = nil })
                        .id(saving.id)
                }
                Text(verbatim: item.stage.task).textSelection(.enabled)

                HStack(spacing: 8) {
                    if let model = item.model {
                        Text(model).font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                    if let role = item.stage.temporary {
                        let skills = item.skills ?? role.skills
                        if !skills.isEmpty {
                            Text(skills.sorted().map { "$" + $0 }.joined(separator: " · "))
                                .font(.caption)
                                .foregroundStyle(Color.inkSecondary)
                        }
                    }
                    if !item.dependencies.isEmpty {
                        Text((item.waiting_for.isEmpty ? "依赖 " : "等待 ") +
                             (item.waiting_for.isEmpty ? item.dependencies : item.waiting_for).map { "#\($0)" }.joined(separator: "、"))
                            .font(.caption)
                            .foregroundStyle(Color.inkSecondary)
                    }
                }

                if let reason = item.reason { Text(reason).foregroundStyle(Color.clay) }
                if let question = item.question { Text(question).fontWeight(.semibold) }

                if !item.feedback.isEmpty {
                    DisclosureGroup("补充说明与返工要求") {
                        Text(verbatim: item.feedback.trimmingCharacters(in: .whitespacesAndNewlines))
                            .font(.callout)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                if !readOnly && (live || canRework) && (selected == item.id || (live && item.question != nil)) && editing == nil {
                    feedback(item)
                }
                ForEach(item.history) { attempt in attemptView(attempt) }
            }
        }
    }

    @ViewBuilder private func attemptView(_ attempt: Graph.Attempt) -> some View {
        let labels = ["check_output": "交付检查", "review_changes": "审查裁决"]
        DisclosureGroup("第 \(attempt.attempt) 次 · \(status(attempt.status)) · \(attempt.steps.count) 步") {
            VStack(alignment: .leading, spacing: 6) {
                ForEach(attempt.steps.indices, id: \.self) { i in
                    let step = attempt.steps[i]
                    HStack {
                        Text(step.kind == "model" ? "模型请求" : (labels[step.name] ?? step.name))
                        Spacer()
                        Text(status(step.status)).foregroundStyle(Color.inkSecondary)
                    }
                    if let report = step.report { Text(report).textSelection(.enabled) }
                }
                if let output = attempt.answer ?? attempt.reason { MarkdownText(source: output, showFooter: false) }
                if let id = attempt.conversation_id { ChildResult(api: api, id: id) }
            }.padding(.vertical, 6)
        }.font(.caption)
    }

    @ViewBuilder private func feedback(_ item: Graph.Node) -> some View {
        if canRework {
            Text("将重跑这一步和所有依赖它的后续步骤。其他已完成的结果会保留。")
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)
        }
        HStack {
            TextField(canRework ? "填写返工要求" : "补充说明或回答问题", text: Binding(get: { replies[item.id] ?? "" }, set: { replies[item.id] = $0 }))
                .textFieldStyle(.roundedBorder)
            Button(canRework ? "返工并继续" : "发送") {
                if canRework {
                    let note = replies[item.id] ?? ""
                    Task { await store.control(run, action: "resume", rework: ["id": item.id, "revision": item.revision, "feedback": note]) }
                } else { submit("feedback", item.id, item.revision) }
            }
            .buttonStyle(.borderedProminent)
            .disabled(busy || (replies[item.id] ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
    }

    private func editor(_ draft: Binding<WorkflowStage>, _ id: Int, _ data: Graph) -> some View {
        SurfaceCard(padding: 12, radius: 10) {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    StageMember(stage: draft, members: candidates, prefs: prefs)
                    StageAccess(stage: draft)
                    if id > 1 { NodeDependencies(count: id - 1, stage: draft) }
                }
                StageOptions(stage: draft, prefs: prefs)
                TextField("任务说明", text: draft.task, axis: .vertical)
                HStack {
                    Button("取消") { editing = nil; selected = nil }
                    Button("保存") {
                        let node = data.nodes.first { $0.id == id }
                        submit(node == nil ? "append" : "edit", id, node?.revision ?? 0)
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(busy || draft.wrappedValue.task.isEmpty)
                }
            }.textFieldStyle(.roundedBorder)
        }
    }

    private func submit(_ action: String, _ id: Int, _ revision: Int) {
        busy = true
        issue = nil
        Task {
            defer { busy = false }
            do {
                var body: [String: Any] = ["action": action, "id": id, "revision": revision]
                if action == "feedback" { body["feedback"] = replies[id] }
                if ["edit", "append"].contains(action), let editing {
                    body["stage"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(editing))
                }
                graph = try await api.read(path, "POST", body)
                editing = nil; selected = nil; replies[id] = nil
            } catch { issue = error.localizedDescription }
        }
    }

    private func promote(_ item: Graph.Node, name: String) {
        guard !busy else { return }
        busy = true
        issue = nil
        Task {
            defer { busy = false }
            do {
                let agent: Agent = try await api.read(path + "/\(item.id)/promote", "POST", ["name": name, "revision": item.revision])
                saving = nil
                if !store.agents.contains(where: { $0.id == agent.id }) { store.agents.append(agent) }
                graph = try await api.read(path)
            } catch { issue = error.localizedDescription }
        }
    }
}

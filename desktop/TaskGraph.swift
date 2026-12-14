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
            ForEach(1..<(count+1), id: \.self) { n in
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
    struct Attempt: Decodable, Identifiable {
        let id: Int, attempt: Int, status: String, started: String
        let reason: String?, answer: String?
    }
    struct Node: Decodable, Identifiable {
        let id: Int, revision: Int, attempt: Int, status: String, stage: WorkflowStage
        let dependencies: [Int], waiting_for: [Int], feedback: String
        let reason: String?, question: String?
        let history: [Attempt]
    }
    let status: String, nodes: [Node]
}

struct TaskGraphView: View {
    let api: API
    let chat: Int, run: Int, live: Bool
    @EnvironmentObject private var store: Workspace
    @LocalState private var graph: Graph?
    @LocalState private var issue: String?
    @LocalState private var note = ""
    @LocalState private var selected: Int?
    @LocalState private var editing: WorkflowStage?
    @LocalState private var busy = false
    private var path: String { "conversations/\(chat)/runs/\(run)/graph" }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let graph, !graph.nodes.isEmpty {
                let done = graph.nodes.filter { $0.status == "completed" }.count
                HStack {
                    Label("任务依赖", systemImage: "point.3.connected.trianglepath.dotted").fontWeight(.semibold)
                    ProgressView(value: Double(done), total: Double(graph.nodes.count)).frame(maxWidth: 160)
                    Text("\(done)/\(graph.nodes.count)").monospacedDigit()
                    Spacer()
                    if live && graph.nodes.count < 8 {
                        Button("追加任务") {
                            selected = graph.nodes.count + 1
                            editing = WorkflowStage(agent_id: graph.nodes[0].stage.agent_id, task: "", read_only: true)
                        }
                    }
                }
                ForEach(graph.nodes) { item in row(item) }
                if let selected, let draft = editing {
                    editor(Binding(get: { editing ?? draft }, set: { editing = $0 }), selected, graph)
                }
            }
            if let issue { Text(issue).foregroundStyle(Color.clay) }
        }.font(.callout)
        .task(id: run) {
            repeat {
                do {
                    let snapshot: Graph = try await api.read(path)
                    try Task.checkCancellation()
                    if !busy { graph = snapshot }
                    if !live || snapshot.status != "running" { break }
                    try await Task.sleep(for: .milliseconds(800))
                } catch { if !Task.isCancelled { issue = error.localizedDescription }; break }
            } while !Task.isCancelled
        }
    }

    private func status(_ value: String) -> String {
        ["completed":"完成", "waiting":"待启动", "running":"进行中", "blocked":"被阻塞", "failed":"失败",
         "stopped":"已停止", "interrupted":"已中断"][value] ?? value
    }
    private func row(_ item: Graph.Node) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("#\(item.id)").monospacedDigit().fontWeight(.bold)
                Text(store.agents.first { $0.id == item.stage.agent_id }?.name ?? "助手")
                if !item.dependencies.isEmpty {
                    Text("← " + item.dependencies.map { "#\($0)" }.joined(separator: "  ")).foregroundStyle(.secondary)
                }
                Spacer()
                Text(status(item.status)).foregroundStyle(item.status == "completed" ? Color.green : Color.secondary)
                if live && ["running","waiting"].contains(item.status) {
                    Menu {
                        Button("补充说明") { selected = item.id; note = ""; editing = nil }
                        if item.status == "waiting" {
                            Button("调整任务") { selected = item.id; editing = item.stage }
                        }
                        Button("停止此任务", role: .destructive) { submit("stop", item.id, item.revision) }
                    } label: { Image(systemName: "ellipsis.circle") }.fixedSize().disabled(busy)
                }
            }
            Text(verbatim: item.stage.task).textSelection(.enabled)
            if let reason = item.reason { Text(reason).foregroundStyle(Color.clay) }
            if !item.waiting_for.isEmpty {
                Text("等待 " + item.waiting_for.map { "#\($0)" }.joined(separator: "、")).foregroundStyle(.secondary)
            }
            if let question = item.question { Text(question).bold() }
            if live && (selected == item.id || item.question != nil) && editing == nil {
                HStack {
                    TextField("补充说明或回答问题", text: $note)
                    Button("发送") { submit("feedback", item.id, item.revision) }.disabled(busy || note.isEmpty)
                }
            }
            ForEach(item.history.filter { $0.status != "running" }) { attempt in
                DisclosureGroup("第 \(attempt.attempt) 次 · \(status(attempt.status)) · \(attempt.started) UTC") {
                    MarkdownText(source: attempt.answer ?? attempt.reason ?? "无输出")
                }.font(.caption)
            }
        }.padding(10).background(Color.rail, in: RoundedRectangle(cornerRadius: 9))
    }

    private func editor(_ draft: Binding<WorkflowStage>, _ id: Int, _ data: Graph) -> some View {
        VStack(alignment: .leading) {
            HStack {
                Picker("负责人", selection: draft.agent_id) {
                    ForEach(store.agents) { Text($0.name).tag($0.id) }
                }
                Toggle("只读", isOn: draft.read_only)
                if id > 1 { NodeDependencies(count: id - 1, stage: draft) }
            }
            TextField("任务说明", text: draft.task, axis: .vertical)
            HStack {
                Button("取消") { editing = nil; selected = nil }
                Button("保存") {
                    let node = data.nodes.first { $0.id == id }
                    submit(node == nil ? "append" : "edit", id, node?.revision ?? 0)
                }.disabled(busy || draft.wrappedValue.task.isEmpty)
            }
        }
    }
    private func submit(_ action: String, _ id: Int, _ revision: Int) {
        busy = true
        issue = nil
        Task {
            defer { busy = false }
            do {
                var body: [String: Any] = ["action":action,"id":id,"revision":revision]
                if action == "feedback" { body["feedback"] = note }
                if ["edit","append"].contains(action), let editing {
                    body["stage"] = try JSONSerialization.jsonObject(with: JSONEncoder().encode(editing))
                }
                graph = try await api.read(path, "POST", body)
                editing = nil; selected = nil; note = ""
            } catch { issue = error.localizedDescription }
        }
    }
}

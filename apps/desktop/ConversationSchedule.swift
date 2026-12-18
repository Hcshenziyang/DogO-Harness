import SwiftUI

private struct Board: Decodable {
    struct Job: Decodable, Identifiable {
        struct Spec: Decodable {
            let message: String, watch: String, agent_id: Int
            let interval: Int
            enum CodingKeys: String, CodingKey { case message, watch, agent_id, interval = "repeat" }
        }
        let id: Int, chat: Int, spec: Spec, due: Int, last_run: Int?, error: String?
    }
    let jobs: [Job]
}

struct ConversationSchedule: View {
    let chatID: Int
    @Bindable var draft: ScheduleDraft
    @EnvironmentObject private var store: Workspace
    @LocalState private var board: Board?
    @LocalState private var issue: String?
    private var path: String { "tasks?chat=\(chatID)" }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("定时与文件触发计划").font(.headline)
                Spacer()
                Button("刷新") { Task { await reload() } }
                    .buttonStyle(SoftPillStyle())
            }
            if let issue { Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled) }
            if let board { schedules(board) } else { ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity) }
            Spacer(minLength: 0)
        }
        .background(Color.paper)
        .task(id: path) {
            repeat {
                await reload()
                try? await Task.sleep(for: .seconds(3))
            } while !Task.isCancelled
        }
    }

    private func schedules(_ data: Board) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            SurfaceCard(padding: 12) {
                VStack(alignment: .leading, spacing: 10) {
                    if let chat = store.active, chat.id == chatID, let agent = store.receiver {
                        Text("\(chat.title) · \(agent.name) · \(store.useWorkflow ? "协作流程" : "普通任务")")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(Color.inkSecondary)
                            .lineLimit(1)
                        TextField("任务指令", text: $draft.instruction, axis: .vertical)
                            .textFieldStyle(.roundedBorder)
                            .lineLimit(1...4)
                        HStack(spacing: 8) {
                            Picker("触发", selection: $draft.trigger) {
                                Text("一次").tag(0); Text("周期").tag(1); Text("文件变化").tag(2)
                            }.frame(width: 120)
                            if draft.trigger == 2 {
                                TextField("已存在的文本文件相对路径", text: $draft.watch).textFieldStyle(.roundedBorder)
                            } else {
                                DatePicker("", selection: $draft.start).labelsHidden()
                            }
                            Spacer()
                        }
                        HStack {
                            if draft.trigger == 1 {
                                Stepper("每 \(draft.minutes) 分钟", value: $draft.minutes, in: 1...525600)
                                    .font(.callout)
                            }
                            Spacer()
                            Button("添加") {
                                var body: [String: Any] = ["chat": chat.id, "agent_id": agent.id, "message": draft.instruction,
                                                           "workflow": store.useWorkflow, "start": draft.trigger == 2 ? 0 : Int(draft.start.timeIntervalSince1970),
                                                           "repeat": draft.trigger == 1 ? draft.minutes * 60 : 0, "watch": draft.trigger == 2 ? draft.watch : ""]
                                if let id = store.selectedSpace { body["workspace_id"] = id }
                                act("tasks", "POST", body)
                            }
                            .buttonStyle(.borderedProminent)
                            .disabled(draft.busy || draft.instruction.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || (draft.trigger == 2 && draft.watch.isEmpty) || store.missingSpace)
                        }
                    } else {
                        Text("先打开一个会话，再添加计划。").foregroundStyle(Color.inkSecondary)
                    }
                    Text("使用所选会话、助手和工作目录。服务在线时运行，离线错过的周期合并执行一次。")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }
            }

            let jobs = data.jobs.filter { $0.chat == store.active?.id }
            if jobs.isEmpty {
                Text("当前会话尚未设置后台计划")
                    .font(.callout)
                    .foregroundStyle(Color.inkSecondary)
                    .padding(.vertical, 8)
            } else {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(jobs) { job in
                            SurfaceCard(padding: 12) {
                                HStack {
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(job.spec.message).fontWeight(.medium).lineLimit(2)
                                        if let error = job.error { Text(error).font(.caption).foregroundStyle(Color.statusDanger) }
                                        if job.due == 0 {
                                            Text(job.last_run.map { "已提交任务 #\($0)" } ?? "已停止")
                                                .font(.caption).foregroundStyle(Color.inkSecondary)
                                        } else if !job.spec.watch.isEmpty {
                                            Text("监测 " + job.spec.watch).font(.caption).foregroundStyle(Color.inkSecondary)
                                        } else {
                                            Text("下次 " + Date(timeIntervalSince1970: TimeInterval(job.due)).formatted() + (job.spec.interval > 0 ? " · 每 \(job.spec.interval / 60) 分钟" : ""))
                                                .font(.caption).foregroundStyle(Color.inkSecondary)
                                        }
                                    }
                                    Spacer()
                                    Button("移除计划") { act("tasks/\(job.id)", "DELETE") }
                                        .buttonStyle(SoftPillStyle(tint: .statusDanger))
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private func reload() async {
        let wanted = path
        do {
            let result: Board = try await store.api.read(wanted)
            if !Task.isCancelled && path == wanted { board = result }
        } catch { if !Task.isCancelled { issue = error.localizedDescription } }
    }

    private func act(_ path: String, _ method: String = "POST", _ body: [String: Any] = [:]) {
        guard !draft.busy else { return }
        draft.busy = true
        Task {
            defer { draft.busy = false }
            do {
                _ = try await store.api.request(path, method, body)
                issue = nil
                if path == "tasks" && method == "POST" && body["message"] as? String == draft.instruction { draft.instruction = "" }
                await reload()
            } catch { issue = error.localizedDescription }
        }
    }
}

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

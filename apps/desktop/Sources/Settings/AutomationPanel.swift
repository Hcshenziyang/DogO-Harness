import SwiftUI

private struct AutomationState: Decodable {
    struct Plan: Decodable, Identifiable {
        struct Config: Decodable {
            struct Destination: Decodable {
                struct Target: Decodable { let conversation_id: Int? }
                let target: Target
                let action: String?
            }
            let project: Int?
            let text: String
            let destination: Destination
            let workspace_id: Int?
            let inference: Inference?
        }
        let id: Int, source: String, config: Config, due: Int?, error: String?
        let model, workspace_root: String?
    }
    let sources: [String], available: Bool, enabled: [String: Bool], plans: [Plan], recent: [SessionNotice]
}

struct AutomationPanel: View {
    @EnvironmentObject private var store: Workspace
    @LocalState private var state: AutomationState?
    @LocalState private var source = "greeting"
    @LocalState private var text = ""
    @LocalState private var create = false
    @LocalState private var run = false
    @LocalState private var bindings = AutomationBinding()
    @LocalState private var readable = false
    @LocalState private var notify = false
    @LocalState private var due = Date().addingTimeInterval(3600)
    @LocalState private var days = 7
    @LocalState private var error = ""
    @LocalState private var busy = false

    var body: some View {
        Form {
            if !error.isEmpty { Text(error).foregroundStyle(Color.statusDanger) }
            if let state {
                Section("控制") {
                    toggle("*", "允许自动触发", state)
                    if state.available {
                        if state.sources.contains("greeting") { toggle("greeting", "启动问候", state) }
                        if state.sources.contains("scheduler") { toggle("scheduler", "定时任务", state) }
                    }
                    Text("暂停不会中断正在执行的任务。自动任务受全局权限限制，已有会话设置更严格时按会话设置执行。")
                        .font(.caption).foregroundStyle(.secondary)
                }
                if state.available { editor }
                if !state.plans.isEmpty {
                    Section("计划") {
                        ForEach(state.plans) { plan in
                            HStack {
                                VStack(alignment: .leading) {
                                    Text(plan.config.text).lineLimit(2)
                                    if plan.config.destination.action == "run" {
                                        planScope(plan)
                                    }
                                    if let due = plan.due, due > 0 {
                                        Text(Date(timeIntervalSince1970: Double(due)), style: .date) + Text(" ") + Text(Date(timeIntervalSince1970: Double(due)), style: .time)
                                    } else if plan.source == "greeting" { Text("每日首次启动") }
                                    if let reason = plan.error { Text(reason).foregroundStyle(Color.statusDanger) }
                                }
                                Spacer()
                                Button("删除", role: .destructive) { change("DELETE", path: "automation/\(plan.id)") }
                            }
                        }
                    }
                }
                Section("最近触发") {
                    Button("刷新") { change("GET") }
                    ForEach(state.recent) { item in
                        VStack(alignment: .leading) {
                            Text("#\(item.id) · \(item.source) · 会话 \(item.chat) · \(item.status)").font(.caption)
                            Text(verbatim: item.text).lineLimit(2)
                            if let reason = item.return_error ?? item.error { Text(reason).foregroundStyle(Color.statusDanger) }
                        }
                    }
                }
            }
        }
        .formStyle(.grouped).disabled(busy)
        .task { await refresh() }
        .onChange(of: store.project) { _, _ in bindings.workspace = nil }
    }

    private var editor: some View {
        Section("新建计划") {
            Picker("触发条件", selection: $source) {
                if state?.sources.contains("greeting") == true { Text("每日首次启动").tag("greeting") }
                if state?.sources.contains("scheduler") == true { Text("定时").tag("scheduler") }
            }
            if source == "scheduler" {
                DatePicker("首次执行", selection: $due)
                Stepper("每 \(days) 天（按 24 小时间隔）", value: $days, in: 1...365)
                Text("应用退出时暂停，下次启动只补最近一次。 ").font(.caption)
            }
            Toggle("每次新建独立会话", isOn: $create)
            Text(create ? "当前范围 · 新会话" : "目标 · \(store.active?.title ?? "请先打开会话")")
            TextField("任务或通知内容", text: $text, axis: .vertical).lineLimit(2...6)
            Toggle("触发时调用 DogO", isOn: $run)
            if run { executionSettings }
            if !run { Toggle("允许 DogO 在下轮读取", isOn: $readable) }
            if create && run && store.active != nil { Toggle("完成后通知当前会话", isOn: $notify) }
            Button("添加计划") { save() }
                .buttonStyle(PrimaryPillStyle())
                .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || (!create && store.active == nil)
                          || (run && (store.loadingSpaces || !validBinding)))
        }
    }

    private func ceiling(_ chat: Int?) -> PermissionMode {
        let global = store.permissions.mode
        return chat.flatMap { store.permissions.conversations[$0] }?.restricted(to: global) ?? global
    }

    private func modelName(_ id: String?) -> String {
        guard let id, !id.isEmpty else { return "未配置" }
        return store.models.first { $0.id == id }?.sourcedName ?? id
    }

    private var validBinding: Bool {
        if let id = bindings.model, !store.models.contains(where: { $0.id == id }) { return false }
        if let id = bindings.workspace, !store.spaces.contains(where: { $0.id == id }) { return false }
        return true
    }

    @ViewBuilder private var executionSettings: some View {
        Picker("模型", selection: $bindings.model) {
            Text("跟随默认 · " + modelName(store.receiver?.model)).tag(nil as String?)
            ForEach(store.models) { choice in
                Text("固定 · " + choice.sourcedName).tag(Optional(choice.id))
            }
        }
        if store.project != nil {
            Picker("工作目录", selection: $bindings.workspace) {
                Text("跟随默认 · " + (store.folder?.workspace_root ?? "未设置项目默认目录")).tag(nil as Int?)
                ForEach(store.spaces) { space in
                    Text("固定 · " + space.root).tag(Optional(space.id))
                }
            }
        } else {
            Text("工作目录 · 普通会话默认目录").font(.caption).foregroundStyle(.secondary)
        }
        if !validBinding {
            Text("所选模型或目录已不可用，请重新选择。").foregroundStyle(Color.statusWarning)
        }
        Text("权限上限 · " + ceiling(create ? nil : store.active?.id).title + "。跟随默认值的选项将在触发时重新读取。")
            .font(.caption).foregroundStyle(.secondary)
    }

    private func planScope(_ plan: AutomationState.Plan) -> some View {
        let config = plan.config
        let bound = ceiling(config.destination.target.conversation_id)
        let label = config.inference == nil ? "默认模型" : "固定模型"
        let model = modelName(plan.model ?? config.inference?.model)
        let mode = config.workspace_id == nil ? "默认目录" : "固定目录"
        let directory = plan.workspace_root ?? (config.workspace_id == nil ? "未指定目录" : "目录已失效")
        return VStack(alignment: .leading, spacing: 3) {
            Text(label + " · " + model + " · 权限上限 " + bound.title)
            Text(verbatim: mode + " · " + directory).lineLimit(2).truncationMode(.middle).help(directory)
        }
        .font(.caption).foregroundStyle(.secondary)
    }

    private func toggle(_ key: String, _ title: String, _ snapshot: AutomationState) -> some View {
        Toggle(title, isOn: Binding(get: { snapshot.enabled[key] ?? false }, set: { value in
            change("PUT", body: ["source": key, "enabled": value])
        }))
    }

    private func save() {
        var target: [String: Any] = ["type": "new", "title": String(text.prefix(48))]
        if !create, let active = store.active { target = ["type": "existing", "conversation_id": active.id] }
        let destination: [String: Any] = ["target": target, "action": run ? "run" : "notify", "model_readable": !run && readable]
        var body: [String: Any] = ["source": source, "text": text, "destination": destination]
        body["project"] = create ? store.project : store.active?.project_id
        body.merge(bindings.fields(run: run, current: store.currentInference)) { _, new in new }
        if source == "scheduler" { body["due"] = Int(due.timeIntervalSince1970); body["period"] = days * 86400 }
        if create && run && notify, let active = store.active {
            body["on_finish"] = ["target": ["type": "existing", "conversation_id": active.id] as [String: Any]]
        }
        change("POST", body: body)
    }

    private func change(_ method: String, path: String = "automation", body: [String: Any]? = nil) {
        busy = true
        Task { @MainActor in
            defer { busy = false }
            do {
                if method != "GET" { _ = try await store.api.request(path, method, body) }
                if method == "POST" { text = ""; bindings = AutomationBinding() }
                await refresh()
            } catch { self.error = error.localizedDescription }
        }
    }
    private func refresh() async {
        do {
            state = try await store.api.read("automation")
            if state?.sources.contains("greeting") != true { source = "scheduler" }
            error = ""
        }
        catch { self.error = error.localizedDescription }
    }
}

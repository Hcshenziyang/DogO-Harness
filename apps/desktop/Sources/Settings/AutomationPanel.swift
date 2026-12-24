import SwiftUI

private struct AutomationState: Decodable {
    struct Plan: Decodable, Identifiable {
        struct Config: Decodable { let text: String }
        let id: Int, source: String, config: Config, due: Int?, error: String?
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
    @LocalState private var readable = false
    @LocalState private var notify = false
    @LocalState private var due = Date().addingTimeInterval(3600)
    @LocalState private var days = 7
    @LocalState private var error = ""
    @LocalState private var busy = false

    var body: some View {
        Form {
            if !error.isEmpty { Text(error).foregroundStyle(.red) }
            if let state {
                Section("控制") {
                    toggle("*", "允许自动触发", state)
                    if state.available {
                        if state.sources.contains("greeting") { toggle("greeting", "启动问候", state) }
                        if state.sources.contains("scheduler") { toggle("scheduler", "定时任务", state) }
                    }
                    toggle("delegation", "异步委派", state)
                    Text("暂停不会中断正在执行的任务。自动推理使用目标助手的全部已配置权限，仍须遵守工具审批规则。")
                        .font(.caption).foregroundStyle(.secondary)
                }
                if state.available { editor }
                if !state.plans.isEmpty {
                    Section("计划") {
                        ForEach(state.plans) { plan in
                            HStack {
                                VStack(alignment: .leading) {
                                    Text(plan.config.text).lineLimit(2)
                                    if let due = plan.due, due > 0 {
                                        Text(Date(timeIntervalSince1970: Double(due)), style: .date) + Text(" ") + Text(Date(timeIntervalSince1970: Double(due)), style: .time)
                                    } else if plan.source == "greeting" { Text("每日首次启动") }
                                    if let reason = plan.error { Text(reason).foregroundStyle(.red) }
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
                            if let reason = item.return_error ?? item.error { Text(reason).foregroundStyle(.red) }
                        }
                    }
                }
            }
        }
        .formStyle(.grouped).disabled(busy)
        .task { await refresh() }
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
            Text(create ? "当前项目 · \(store.selected?.name ?? "未选助手")" : "目标：\(store.active?.title ?? "请先打开会话")")
            TextField("任务或通知内容", text: $text, axis: .vertical).lineLimit(2...6)
            Toggle("触发时调用助手", isOn: $run)
            if !run { Toggle("允许助手在下轮读取", isOn: $readable) }
            if create && run && store.active != nil { Toggle("完成后通知当前会话", isOn: $notify) }
            Button("添加计划") { save() }
                .disabled(text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || (!create && store.active == nil))
        }
    }

    private func toggle(_ key: String, _ title: String, _ snapshot: AutomationState) -> some View {
        Toggle(title, isOn: Binding(get: { snapshot.enabled[key] ?? false }, set: { value in
            change("PUT", body: ["source": key, "enabled": value])
        }))
    }

    private func save() {
        var target: [String: Any] = ["type": "new", "title": String(text.prefix(48)), "agent_id": store.agent]
        if !create, let active = store.active { target = ["type": "existing", "conversation_id": active.id] }
        let destination: [String: Any] = ["target": target, "action": run ? "run" : "notify", "model_readable": !run && readable]
        var body: [String: Any] = ["source": source, "text": text, "destination": destination]
        body["project"] = create ? store.project : store.active?.project_id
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
                if method == "POST" { text = "" }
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

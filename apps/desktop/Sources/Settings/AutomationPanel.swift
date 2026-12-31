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
            let period: Int?
            let destination: Destination
            let workspace_id: Int?
            let inference: Inference?
        }
        let id: Int, source: String, config: Config, due: Int?, error: String?
        let model, workspace_root: String?
    }
    let sources: [String], available: Bool, enabled: [String: Bool], plans: [Plan], recent: [SessionNotice]
}

extension SessionNotice {
    var sourceLabel: String {
        switch source {
        case "greeting": "每天首次打开 DogO"
        case "scheduler": "定时任务"
        default: source
        }
    }

    var deliveryLabel: String {
        switch status {
        case "visible": "仅展示"
        case "pending": "待读取"
        case "bound": "处理中"
        case "consumed": "已处理"
        case "replaced": "已替换"
        case "expired", "stale": "已过期"
        default: runStatusLabel(status)
        }
    }
}

/// 计划列表覆盖全部项目。只有新建计划时才使用当前窗口的项目和会话。
struct AutomationPanel: View {
    private enum Tab: String, CaseIterable {
        case plans = "全部计划"
        case history = "最近记录"
    }

    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var state: AutomationState?
    @LocalState private var tab = Tab.plans
    @LocalState private var creating: Bool
    @LocalState private var deleting: AutomationState.Plan?
    @LocalState private var discard: DiscardRequest?
    @LocalState private var source = "scheduler"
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

    init(creating: Bool = false) {
        _creating = State(initialValue: creating)
    }

    private var currentChat: Chat? {
        guard let chat = store.active, chat.archived != true, chat.project_id == store.project else { return nil }
        return chat
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Label(creating ? "新建计划" : "计划任务", systemImage: "calendar.badge.clock")
                    .font(.title2.bold()).foregroundStyle(Color.ink, Color.clay)
                Spacer()
                if !creating {
                    Button("刷新", systemImage: "arrow.clockwise") { change("GET") }
                        .labelStyle(.iconOnly).buttonStyle(ToolbarIconStyle()).help("刷新计划和记录")
                        .disabled(!store.online || busy)
                    Button("完成") { dismiss() }.buttonStyle(SoftPillStyle())
                        .keyboardShortcut(.cancelAction).disabled(busy)
                }
            }
            Divider().overlay(Color.hairline)
            if !store.online {
                ContentUnavailableView("本地服务未连接", systemImage: "bolt.slash")
            } else if let state {
                if creating {
                    editor(state)
                } else {
                    overview(state)
                }
            } else if error.isEmpty {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                Spacer()
            }
            if !error.isEmpty {
                Label(error, systemImage: "exclamationmark.circle")
                    .font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled)
            }
            if creating {
                Divider().overlay(Color.hairline)
                HStack {
                    if busy { ProgressView().controlSize(.small) }
                    Spacer()
                    Button("取消") {
                        $discard.check(!text.isEmpty) { creating = false; error = "" }
                    }.buttonStyle(SoftPillStyle()).keyboardShortcut(.cancelAction)
                    Button("添加计划") { save() }.buttonStyle(PrimaryPillStyle())
                        .disabled(!canSave)
                }
                .disabled(busy)
            }
        }
        .padding(22)
        .frame(width: min(700, (NSScreen.main?.visibleFrame.width ?? 800) - 60),
               height: min(570, (NSScreen.main?.visibleFrame.height ?? 700) - 72))
        .background(Color.paper).foregroundStyle(Color.ink).tint(Color.clay)
        .interactiveDismissDisabled(creating || busy)
        .confirmDiscard($discard)
        .alert("删除这项计划？", isPresented: Binding(
            get: { deleting != nil }, set: { if !$0 { deleting = nil } }
        ), presenting: deleting) { plan in
            Button("取消", role: .cancel) {}
            Button("删除计划", role: .destructive) { change("DELETE", path: "automation/\(plan.id)") }
        } message: { plan in
            Text(verbatim: String(plan.config.text.prefix(100)))
        }
        .task(id: store.online) {
            guard store.online else { return }
            await refresh()
        }
        .onChange(of: store.project) { _, _ in bindings.workspace = nil }
    }

    @ViewBuilder private func overview(_ state: AutomationState) -> some View {
        HStack(spacing: 10) {
            SettingsTabs(items: Tab.allCases, selection: $tab, busy: busy)
            if state.available {
                if !state.plans.isEmpty || state.enabled["*"] == false {
                    let enabled = state.enabled["*"] != false
                    Button(enabled ? "全部暂停" : "恢复计划", systemImage: enabled ? "pause" : "play") {
                        change("PUT", body: ["source": "*", "enabled": !enabled])
                    }
                    .buttonStyle(SoftPillStyle()).fixedSize()
                    .help("适用于所有项目。暂停后，已开始的任务会继续执行，完成通知将在恢复后发送。")
                }
                Button("新建计划", systemImage: "plus") { startPlan(state) }
                    .buttonStyle(PrimaryPillStyle()).fixedSize()
            }
        }
        .disabled(busy)
        if tab == .history {
            if state.recent.isEmpty {
                ContentUnavailableView("暂无执行记录", systemImage: "clock.arrow.circlepath")
            } else {
                ScrollView {
                    LazyVStack(spacing: 10) {
                        ForEach(state.recent) { item in
                            SurfaceCard {
                                VStack(alignment: .leading, spacing: 6) {
                                    HStack {
                                        Text(item.sourceLabel + " · " + chatName(item.chat))
                                            .font(.callout).lineLimit(1).foregroundStyle(Color.inkSecondary)
                                        Spacer()
                                        StatusPill(text: item.deliveryLabel)
                                    }
                                    Text(verbatim: item.text).lineLimit(3).textSelection(.enabled)
                                    if let reason = item.return_error ?? item.error {
                                        Text(verbatim: reason).font(.callout).foregroundStyle(Color.statusDanger)
                                    }
                                }
                            }
                        }
                    }.padding(2)
                }
            }
        } else {
            if !state.available {
                Label("此版本不支持计划任务。", systemImage: "info.circle")
                    .font(.callout).foregroundStyle(Color.inkSecondary)
            } else if state.enabled["*"] == false {
                Label("全部计划和完成通知已暂停，已开始的任务会继续执行。", systemImage: "pause.circle")
                    .font(.callout).foregroundStyle(Color.statusWarning)
            } else {
                // 兼容已经按来源暂停的计划，不能移除旧开关后静默启用或让用户无法恢复。
                ForEach(["scheduler", "greeting"], id: \.self) { key in
                    if state.sources.contains(key), state.enabled[key] == false {
                        HStack {
                            Text(key == "scheduler" ? "定时计划已暂停" : "每天首次打开 DogO 时的计划已暂停")
                                .foregroundStyle(Color.statusWarning)
                            Button("恢复") { change("PUT", body: ["source": key, "enabled": true]) }
                                .buttonStyle(.link).disabled(busy)
                        }
                        .font(.callout)
                    }
                }
            }
            if state.plans.isEmpty {
                ContentUnavailableView("还没有计划任务", systemImage: "calendar.badge.plus",
                                       description: Text("按时提醒你，或让 DogO 定期处理任务。"))
            } else {
                ScrollView {
                    LazyVStack(spacing: 10) {
                        ForEach(state.plans) { plan in planRow(plan, state) }
                    }.padding(2)
                }
            }
        }
    }

    private func planRow(_ plan: AutomationState.Plan, _ state: AutomationState) -> some View {
        let config = plan.config
        let target = config.destination.target.conversation_id.map(chatName) ?? "每次新建会话"
        return SurfaceCard {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 7) {
                    HStack {
                        Label(config.destination.action == "run" ? "执行任务" : "发送提醒",
                              systemImage: config.destination.action == "run" ? "play.circle" : "bell")
                            .font(.callout.weight(.medium)).foregroundStyle(Color.clay)
                        if !state.sources.contains(plan.source) {
                            StatusPill(text: "不可用", tint: .statusWarning)
                        } else if state.enabled[plan.source] == false {
                            StatusPill(text: "已暂停", tint: .statusWarning)
                        }
                        Text(projectName(config.project) + " · " + target)
                            .font(.callout).lineLimit(1).foregroundStyle(Color.inkSecondary)
                    }
                    Text(verbatim: config.text).lineLimit(3).textSelection(.enabled)
                    if plan.source == "greeting" {
                        Text("每天首次打开 DogO").font(.callout)
                    } else if let due = plan.due, due > 0 {
                        let next = Date(timeIntervalSince1970: Double(due)).formatted(date: .abbreviated, time: .shortened)
                        let period = config.period.flatMap { $0.isMultiple(of: 86400) ? "每 \($0 / 86400) 天 · " : nil } ?? ""
                        Text(period + "下次 " + next).font(.callout)
                    }
                    if config.destination.action == "run" { planScope(plan) }
                    if let reason = plan.error {
                        Text(verbatim: reason).font(.callout).foregroundStyle(Color.statusDanger)
                    }
                }
                Spacer(minLength: 0)
                Button("删除", systemImage: "trash") { deleting = plan }
                    .buttonStyle(ToolbarIconStyle()).labelStyle(.iconOnly).help("删除计划").disabled(busy)
            }
        }
    }

    private func startPlan(_ state: AutomationState) {
        error = ""
        source = state.sources.contains("scheduler") ? "scheduler" : "greeting"
        create = currentChat == nil
        text = ""
        run = false
        notify = false
        readable = false
        bindings = AutomationBinding()
        days = 7
        due = Date().addingTimeInterval(3600)
        creating = true
    }

    private func editor(_ state: AutomationState) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 12) {
                        Picker("执行时间", selection: $source) {
                            if state.sources.contains("scheduler") { Text("定期执行").tag("scheduler") }
                            if state.sources.contains("greeting") { Text("每天首次打开 DogO").tag("greeting") }
                        }.pickerStyle(.segmented)
                        if source == "scheduler" {
                            HStack {
                                DatePicker("首次执行", selection: $due)
                                Spacer()
                                Stepper("每 \(days) 天", value: $days, in: 1...365).fixedSize()
                            }
                            Text("退出 DogO 后暂停。再次打开时，只补最近一次。")
                                .font(.caption).foregroundStyle(Color.inkSecondary)
                        }
                        if state.enabled[source] == false {
                            Label("这类计划已暂停。恢复后才会执行。", systemImage: "pause.circle")
                                .font(.callout).foregroundStyle(Color.statusWarning)
                        }
                    }
                }
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 12) {
                        Picker("计划内容", selection: $run) {
                            Text("发送提醒").tag(false)
                            Text("执行任务").tag(true)
                        }.pickerStyle(.segmented)
                        TextField(run ? "例如，汇总本周的项目进展" : "例如，提醒我整理周报", text: $text, axis: .vertical)
                            .textFieldStyle(.roundedBorder).lineLimit(3...6)
                        HStack {
                            Label(projectName(store.project), systemImage: store.project == nil ? "bubble.left" : "folder")
                                .font(.callout.weight(.medium)).lineLimit(1)
                            Spacer()
                            if let chat = currentChat {
                                Picker("目标会话", selection: $create) {
                                    Text("当前会话 · " + chat.displayTitle).tag(false)
                                    Text("每次新建会话").tag(true)
                                }.labelsHidden().frame(maxWidth: 365)
                            } else {
                                Text("每次新建会话").font(.callout)
                            }
                        }
                        if run {
                            if create, currentChat != nil { Toggle("完成后通知当前会话", isOn: $notify) }
                            executionSettings
                        } else {
                            Toggle("允许 DogO 在下次对话时读取提醒", isOn: $readable)
                        }
                    }
                }
            }.padding(2)
        }
        .disabled(busy)
    }

    private func projectName(_ id: Int?) -> String {
        guard let id else { return "普通会话" }
        return store.projects.first { $0.id == id }?.name ?? "项目 \(id)"
    }

    private func chatName(_ id: Int) -> String {
        if let current = store.active, current.id == id { return current.displayTitle }
        return store.sidebarChats.values.lazy.compactMap { group in
            group.first { $0.id == id }?.displayTitle
        }.first ?? "会话 \(id)"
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
        Divider().overlay(Color.hairline)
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
        Label("权限上限 · " + ceiling(create ? nil : currentChat?.id).title, systemImage: "lock.shield")
            .font(.callout).foregroundStyle(Color.inkSecondary)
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

    private var canSave: Bool {
        store.online && state?.available == true && state?.sources.contains(source) == true
        && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        && (create || currentChat != nil) && (!run || (!store.loadingSpaces && validBinding))
    }

    private func save() {
        guard canSave else { return }
        var target: [String: Any] = ["type": "new", "title": String(text.trimmingCharacters(in: .whitespacesAndNewlines).prefix(48))]
        if !create, let chat = currentChat { target = ["type": "existing", "conversation_id": chat.id] }
        let destination: [String: Any] = ["target": target, "action": run ? "run" : "notify", "model_readable": !run && readable]
        var body: [String: Any] = ["source": source, "text": text, "destination": destination]
        body["project"] = store.project
        body.merge(bindings.fields(run: run, current: store.currentInference)) { _, new in new }
        if source == "scheduler" { body["due"] = Int(due.timeIntervalSince1970); body["period"] = days * 86400 }
        if create && run && notify, let chat = currentChat {
            body["on_finish"] = ["target": ["type": "existing", "conversation_id": chat.id] as [String: Any]]
        }
        change("POST", body: body)
    }

    private func change(_ method: String, path: String = "automation", body: [String: Any]? = nil) {
        guard !busy else { return }
        busy = true
        Task { @MainActor in
            defer { busy = false }
            do {
                if method != "GET" { _ = try await store.api.request(path, method, body) }
                if method == "POST" { creating = false; tab = .plans }
                await refresh()
            } catch { self.error = error.localizedDescription }
        }
    }

    private func refresh() async {
        do {
            let updated: AutomationState = try await store.api.read("automation")
            try Task.checkCancellation()
            if state == nil && creating { startPlan(updated) }
            state = updated
            error = ""
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }
}

import SwiftUI

enum GeneralTab: String, CaseIterable {
    case profile = "指令与调度"
    case model = "模型建议"
    case skills = "技能管理"
    case tools = "工具权限"

    var icon: String {
        switch self {
        case .profile: "doc.text"
        case .model: "slider.horizontal.3"
        case .skills: "sparkles"
        case .tools: "lock.shield"
        }
    }
}

struct GeneralSettings: View {
    let id: Int
    @Binding var tab: GeneralTab

    @EnvironmentObject private var store: Workspace

    @LocalState private var instructions = ""
    @LocalState private var memory = ""
    @LocalState private var revision: Int?
    @LocalState private var model = ""
    @LocalState private var choices = [ModelChoice]()
    @LocalState private var prefs = AssistantPreferences()
    @LocalState private var tools = AssistantTools()
    @LocalState private var servers = [Server]()

    private struct SkillTarget: Identifiable, Equatable {
        let global: Bool
        var name: String?
        let id = UUID()
    }
    private enum Subpage: Equatable {
        case skill(SkillTarget)
        case execution(Int)
    }

    @LocalState private var subpage: Subpage?
    @LocalState private var skillName = ""
    @LocalState private var busy = true
    @LocalState private var savedBadge = false
    @LocalState private var policyStatus: Supervision.PolicyStatus?
    @LocalState private var policyIssue: String?
    @LocalState private var policyRevision = 0
    @LocalState private var baseline: Snapshot?
    @LocalState private var discard: DiscardRequest?
    @LocalState private var subpageEdited = false

    private struct Snapshot: Equatable {
        let instructions, memory, model: String
        let preferences: AssistantPreferences
        let tools: AssistantTools
    }

    private var snapshot: Snapshot {
        Snapshot(instructions: instructions, memory: memory, model: model, preferences: prefs, tools: tools)
    }
    private var edited: Bool { baseline.map { $0 != snapshot } ?? false }
    @LocalState private var issue: String?

    private var choice: ModelChoice? { choices.first { $0.id == model } }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let subpage {
                subpageView(subpage)
                    .onPreferenceChange(EditedForm.self) { subpageEdited = $0 }
            } else {
                tabStrip
                if model.hasPrefix("cli/") {
                    SurfaceCard(padding: 10, radius: 10, background: Color.surfaceMuted) {
                        Label("命令行模型只接收文本，包括指令和已启用的上下文。无法调用 DogO 工具或按需读取补充文档。", systemImage: "terminal")
                            .font(.callout)
                            .foregroundStyle(Color.inkSecondary)
                    }
                }
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) {
                        switch tab {
                        case .profile: profile
                        case .model: tuning
                        case .skills: skills
                        case .tools: permissions
                        }
                    }
                    .padding(2)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .textFieldStyle(.roundedBorder)
                .disabled(busy || revision == nil)

                Divider().overlay(Color.hairline)

                footerBar
            }
        }
        .transformPreference(EditedForm.self) { $0 = $0 || edited }
        .confirmDiscard($discard)
        .task(id: id) {
            subpage = nil
            await load()
        }
    }

    @ViewBuilder private func subpageView(_ page: Subpage) -> some View {
        switch page {
        case .skill(let target):
            BreadcrumbBar(
                backTitle: "技能管理",
                title: target.global ? "全局技能" : "项目技能",
                subtitle: target.name.map { "编辑 $\($0)" } ?? "安装或导入 SKILL.md"
            ) {
                $discard.check(subpageEdited) { subpage = nil }
            }
            SkillManager(global: target.global, existing: target.name) {
                subpage = nil
            }
        case .execution(let agentID):
            BreadcrumbBar(
                backTitle: "工具权限",
                title: "执行设置与临时授权",
                subtitle: nil
            ) {
                $discard.check(subpageEdited) { subpage = nil }
            }
            AssistantExecution(agent: agentID) {
                subpage = nil
            }
        }
    }

    private var tabStrip: some View {
        HStack(spacing: 6) {
            ForEach(GeneralTab.allCases, id: \.self) { item in
                let active = tab == item
                Button {
                    tab = item
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: item.icon).font(.caption)
                        Text(item.rawValue).font(.callout.weight(active ? .semibold : .regular))
                    }
                    .foregroundStyle(active ? Color.clay : Color.inkSecondary)
                    .padding(.horizontal, 11)
                    .padding(.vertical, 6)
                    .background(active ? Color.claySoft : Color.surface, in: Capsule())
                    .overlay(Capsule().stroke(active ? Color.clayBorder : Color.hairline, lineWidth: 1))
                }
                .buttonStyle(.plain)
            }
            Spacer()
            if busy { ProgressView().controlSize(.small) }
        }
    }

    private var footerBar: some View {
        HStack(spacing: 10) {
            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled).lineLimit(2)
            } else if choices.isEmpty && !busy {
                Text("先在「全局模型」中配置可用模型。").font(.callout).foregroundStyle(Color.statusWarning)
            } else if edited {
                Text("⌘S 保存设置").font(.callout).foregroundStyle(Color.inkSecondary)
            } else if savedBadge {
                StatusPill(text: "已保存", tint: .statusSuccess, icon: "checkmark")
            } else {
                Text(choice?.sourcedName ?? "请选择可用模型")
                    .font(.callout)
                    .lineLimit(1)
                    .foregroundStyle(Color.inkSecondary)
            }
            Spacer()
            Button("重置") { $discard.check(edited) { Task { await load() } } }
                .disabled(busy)
            Button("保存") { Task { await save() } }
                .buttonStyle(.borderedProminent)
                .keyboardShortcut("s", modifiers: [.command])
                .disabled(busy || revision == nil || choice == nil)
        }
    }

    @ViewBuilder private var profile: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "调度策略", subtitle: "启用后，你直接与调度 Agent 对话。它可以直接回答，也可以按需安排一个或多个执行 Agent，在主任务权限内分工。执行细节见「执行追踪」。个人策略跨项目共享，从新任务起生效。")
                if let status = policyStatus {
                    Text("默认设置 · " + status.label).font(.callout.weight(.medium))
                    if let task = store.history?.progress.turns.first?.task ?? store.history?.paused?.task,
                       let label = task.policyLabel {
                        Text(verbatim: task.title + " · " + label).font(.callout)
                    } else if store.selectedModel?.hasPrefix("cli/") == true {
                        Text("当前会话使用外部命令行模型，未启用调度。").font(.callout).foregroundStyle(Color.statusWarning)
                    }
                    if status.enabled && status.reflection {
                        Text("空闲时，DogO 可按历史权限将已结束任务的对话、分工、工具结果和验收记录发给本轮初始模型复盘。长任务按需分段，可能包含文件内容并产生额外用量。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                        Text("选择「正文与同环境工具」后，调度 Agent 会自动参考同一项目、工作目录和模型连接下近 30 天的经验。经验只含统计和预设建议。将个人策略中的 reflection 设为 false 可同时关闭复盘和自动参考。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                }
                if let warning = policyIssue ?? policyStatus?.issue {
                    Text(verbatim: warning).font(.callout).foregroundStyle(Color.statusWarning)
                        .textSelection(.enabled)
                }
                if let policy = store.api.pipe?.policyURL {
                    Text(verbatim: policy.path).font(.caption).foregroundStyle(Color.inkSecondary)
                        .textSelection(.enabled)
                    HStack {
                        Button("查看策略草案") {
                            let folder = policy.deletingLastPathComponent().appendingPathComponent("candidates")
                            let values = try? folder.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
                            guard values?.isDirectory == true, values?.isSymbolicLink == false else {
                                policyIssue = "暂无可打开的复盘建议目录。"
                                return
                            }
                            NSWorkspace.shared.open(folder)
                        }
                        .buttonStyle(.link)
                        Text("自动参考不会修改 POLICY.md。你可以手动将建议写入个人策略。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                    HStack {
                        Button {
                            let values = try? policy.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
                            guard values?.isRegularFile == true, values?.isSymbolicLink == false, NSWorkspace.shared.open(policy) else {
                                policyIssue = "无法打开个人策略文档，请检查文件路径与访问权限。"
                                return
                            }
                        } label: {
                            Label("打开个人策略文档", systemImage: "doc.text")
                        }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        Button("在访达中显示") { NSWorkspace.shared.activateFileViewerSelecting([policy]) }
                            .buttonStyle(SoftPillStyle())
                        Button("重新检查") { policyRevision += 1 }
                            .buttonStyle(SoftPillStyle())
                    }
                }
            }
        }
        .task(id: policyRevision) {
            do {
                let status: Supervision.PolicyStatus = try await store.api.read("supervisor/policy")
                try Task.checkCancellation()
                policyStatus = status
                policyIssue = nil
            } catch {
                guard !Task.isCancelled else { return }
                policyStatus = nil
                policyIssue = "无法读取调度状态，" + error.localizedDescription
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "系统指令", subtitle: "定义 DogO 的工作方式、交付要求与限制")
                TextField("工作方式、交付要求与限制", text: $instructions, axis: .vertical).lineLimit(3...10)
            }
        }
    }

    private var modelPicker: some View {
        Picker("模型", selection: Binding(get: { model }, set: { model = $0; prefs.effort = "" })) {
            if choice == nil { Text(model.isEmpty ? "请选择模型" : "\(model)（未配置）").tag(model) }
            ForEach(choices) { Text($0.sourcedName).tag($0.id) }
        }
    }

    @ViewBuilder private var tuning: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "默认模型建议", subtitle: "为调度 Agent 建议初始模型和思考强度。你可以在输入栏为当前会话单独选择。")
                modelPicker
                let efforts = EffortScale(choice).values
                if !efforts.isEmpty {
                    Picker("初始思考强度", selection: $prefs.effort) {
                        ForEach(efforts, id: \.self) { Text(effortName($0)).tag($0) }
                    }.pickerStyle(.segmented)
                } else if choice != nil {
                    Text("此模型未提供可选的思考档位。").font(.callout).foregroundStyle(Color.inkSecondary)
                }
                if choice != nil, !model.hasPrefix("cli/") {
                    Text("调度 Agent 可以在授权范围内为不同分工选择不同模型和思考强度。在「执行追踪」中展开步骤，可查看每次请求实际使用的模型。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }
        }
    }

    @ViewBuilder private var skills: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                Toggle("允许读取工作目录中的文件和技能", isOn: $tools.read_file)
                Picker("技能授权", selection: $prefs.skill_mode) {
                    Text("项目与已选全局技能").tag("auto")
                    Text("仅所选").tag("selected")
                    Text("关闭").tag("off")
                }.pickerStyle(.segmented)
                Text(!tools.read_file ? "未授权读取文件，运行时不会载入技能。" : skillExplanation)
                    .font(.callout).foregroundStyle(Color.inkSecondary)
                HStack(spacing: 8) {
                    Button("安装全局技能") { subpage = .skill(SkillTarget(global: true)) }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                    Button("安装项目技能") { subpage = .skill(SkillTarget(global: false)) }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(store.selectedSpace == nil)
                    Spacer()
                    Button("刷新") { Task { await store.refreshSkills() } }
                        .buttonStyle(SoftPillStyle())
                }
            }
        }
        if let issue = store.skillIssue { Text(issue).foregroundStyle(Color.statusDanger) }
        let selective = prefs.skill_mode == "selected"
        skillSection(global: true, selective: selective)
        skillSection(global: false, selective: selective)
        if selective || !prefs.skills.subtracting(store.skills.map(\.name)).isEmpty {
            SurfaceCard {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(prefs.skills.subtracting(store.skills.map(\.name)).sorted(), id: \.self) { name in
                        if selective || name.hasPrefix("global/") {
                            Toggle("$\(name) · 未找到", isOn: skillBinding(name))
                        }
                    }
                    if selective {
                        HStack {
                            TextField("其他目录中的 Skill 名称", text: $skillName)
                            Button("加入") {
                                let name = skillName.trimmingCharacters(in: .whitespacesAndNewlines)
                                if !name.isEmpty { prefs.skills.insert(name); skillName = "" }
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func skillSection(global: Bool, selective: Bool) -> some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                Label(global ? "全局技能" : "项目技能 · " + store.spaceLabel, systemImage: global ? "globe" : "folder")
                    .font(.headline).lineLimit(1)
                if global {
                    Text("勾选并保存后，可跨项目使用，包括普通会话。依赖也需勾选，内容会发送给实际使用该技能的模型。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
                let items = store.skills.filter { $0.global == global }
                if items.isEmpty {
                    Text(global ? "尚未安装全局技能" : "当前没有可用的项目技能")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                }
                ForEach(items) { skill in
                    if skill.id != items.first?.id { Divider().overlay(Color.hairline) }
                    VStack(alignment: .leading, spacing: 4) {
                        HStack {
                            if selective || global { Toggle("$" + skill.name, isOn: skillBinding(skill.name)) }
                            else { Text("$" + skill.name).bold() }
                            Spacer()
                            Button("管理") {
                                let targetName = global ? String(skill.name.dropFirst("global/".count)) : skill.name
                                subpage = .skill(SkillTarget(global: global, name: targetName))
                            }
                            .buttonStyle(SoftPillStyle())
                        }
                        Text(skill.kindName + " · " + skill.description)
                            .font(.callout).foregroundStyle(Color.inkSecondary)
                        Text(skill.path).font(.caption).foregroundStyle(Color.inkSecondary).textSelection(.enabled)
                        if let value = skill.version, !value.isEmpty { Text(value).font(.caption.monospaced()) }
                        if let issue = skill.issue { Text(issue).font(.caption).foregroundStyle(Color.statusDanger) }
                        if let deps = skill.requires, !deps.isEmpty {
                            Text("依赖 · " + deps.joined(separator: "、")).font(.caption).foregroundStyle(Color.inkSecondary)
                            if (global || selective) && prefs.skills.contains(skill.name) && !skill.dependencies.isSubset(of: prefs.skills) {
                                Text("请同时勾选依赖，否则 DogO 无法载入此技能。").font(.caption).foregroundStyle(Color.clay)
                            }
                        }
                    }
                }
            }
        }
    }

    private var skillExplanation: String {
        switch prefs.skill_mode {
        case "off": return "关闭自动发现、提示注入及 load_skill。文件读取仍受权限设置控制。"
        case "selected": return "只提供所选技能的摘要，可输入 $名称 指定载入。"
        default: return "自动发现项目技能和已勾选的全局技能，按需载入。"
        }
    }

    private func skillBinding(_ name: String) -> Binding<Bool> {
        Binding(get: { prefs.skills.contains(name) }, set: { value in
            if value { prefs.skills.insert(name) } else { prefs.skills.remove(name) }
        })
    }

    @ViewBuilder private var permissions: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "历史访问权限", subtitle: "限定对话、执行和复盘时模型可读取的历史。只有「正文与同环境工具」允许自动参考其他任务的经验。本地记录保持完整。")
                Picker("可见范围", selection: $prefs.history_mode) {
                    Text("正文与同环境工具").tag("same")
                    Text("仅对话正文").tag("dialogue")
                    Text("仅本轮").tag("current")
                }.pickerStyle(.segmented)
                if prefs.history_mode == "same" {
                    Text("仅在模型、服务地址和工作目录均一致时沿用旧工具记录。切换后仍共享对话正文。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "内置工具与执行范围", subtitle: "适用于所有项目和普通会话。")
                Toggle("读取工作目录中的文件", isOn: $tools.read_file)
                Toggle("写入工作目录中的文件", isOn: $tools.write_file)
                Toggle("联网搜索", isOn: $tools.webSearchEnabled)
                    .disabled(tools.web_search_configured != true)
                if tools.web_search_configured == true {
                    Text("开启后，执行 Agent 在只读模式下也可联网。搜索词和筛选条件会发送给外部搜索服务，请仅使用公开信息。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                } else {
                    Text("尚未连接搜索服务。请在本机数据目录配置 web-search.json 后重启 DogO。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
                Toggle("Computer Use · 自动操作电脑", isOn: $tools.computer_use)
                if tools.computer_use {
                    #if DOGO_CUA
                    Text("DogO 可使用 Cua Driver 的全部工具，包括浏览器、键鼠、剪贴板与脚本。只读模式禁用桌面工具，手动审批和工作区信任模式下操作前需要确认。窗口内容和截图可能发给模型。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                    if !CGPreflightScreenCaptureAccess() {
                        Button("打开屏幕录制设置") {
                            if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
                                NSWorkspace.shared.open(url)
                            }
                        }
                    }
                    #else
                    Text("DogO 可自动打开应用和网页、读取窗口、点击、输入和滚动。只读模式禁用桌面工具，手动审批和工作区信任模式下操作前需要确认。窗口内容可能发送给远端模型。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                    #endif
                    if !WindowOperations.permitted {
                        Button("打开 macOS 辅助功能设置") {
                            if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                                NSWorkspace.shared.open(url)
                            }
                        }
                    }
                }
                Toggle("申请执行本地命令", isOn: $tools.run_command)
                if tools.run_command {
                    Toggle("自动放行当前目录查询", isOn: $tools.auto_directory_queries)
                        .padding(.leading, 18)
                    Text("限 pwd、ls、ls -a、ls -l、ls -la、ls -al。未隔离的宿主命令以当前用户权限运行，可访问工作目录外的文件。")
                        .font(.caption).foregroundStyle(Color.inkSecondary).padding(.leading, 18)
                }
            }
        }
        SurfaceCard {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    SectionHeading(title: "命令安全隔离与临时授权")
                    Text("配置沙箱隔离、前台远端执行、自动放行名单及撤销临时授权。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
                Spacer()
                Button { subpage = .execution(id) } label: {
                    Label("执行设置与临时授权", systemImage: "lock.shield")
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 8) {
                SectionHeading(title: "MCP 服务摘要", subtitle: "在左侧「MCP 服务」管理连接与逐项授权。")
                if servers.isEmpty {
                    Text("暂未绑定 MCP 服务。").font(.callout).foregroundStyle(Color.inkSecondary)
                } else {
                    ForEach(servers) { server in
                        HStack {
                            Circle().fill(server.connected ? Color.statusSuccess : Color.inkSecondary.opacity(0.4))
                                .frame(width: 7, height: 7)
                            Text(server.name).fontWeight(.medium)
                            Spacer()
                            Text("\(server.connected ? "已连接" : "已断开") · 已授权 \(server.enabled_tools.count) 个工具")
                                .font(.caption).foregroundStyle(Color.inkSecondary)
                        }
                    }
                }
            }
        }
    }

    private func load() async {
        busy = true
        issue = nil
        savedBadge = false
        defer { busy = false }
        do {
            let catalog: ModelChoices = try await store.api.read("models")
            choices = catalog.models
            issue = catalog.warning
            let path = "agents/\(id)"
            let detail: Agent = try await store.api.read(path)
            let permissions: AssistantTools = try await store.api.read(path + "/tools")
            let bindings: Servers = try await store.api.read(path + "/mcp/servers")
            try Task.checkCancellation()
            tools = permissions
            servers = bindings.servers
            instructions = detail.instructions ?? ""
            memory = detail.memory ?? ""
            prefs = detail.preferences ?? AssistantPreferences()
            model = detail.model
            revision = detail.revision
            baseline = snapshot
            await store.refreshSkills()
        } catch { if !Task.isCancelled { issue = error.localizedDescription } }
    }

    private func save() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let saved = try await store.saveSettings(id: id, revision: revision, model: model,
                                                  instructions: instructions, memory: memory, preferences: prefs, tools: tools)
            baseline = snapshot
            // 保存同时更新设置和工具权限，响应只带设置版本。重新读取权限及其版本，
            // 避免下次提交旧版本，或把旧权限套在其他窗口刚写入的新版本上。
            revision = nil
            do {
                tools = try await store.api.read("agents/\(saved.id)/tools")
            } catch {
                issue = "设置已保存，但权限刷新失败。请重置后继续编辑。"
                return
            }
            revision = saved.revision
            baseline = snapshot
            issue = nil
            savedBadge = true
            Task { try? await Task.sleep(for: .seconds(1.8)); savedBadge = false }
        } catch { issue = error.localizedDescription }
    }
}

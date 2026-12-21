import SwiftUI

enum AssistantTab: String, CaseIterable {
    case profile = "身份与指令"
    case model = "模型与上下文"
    case skills = "技能管理"
    case tools = "工具权限"
    case team = "协作流程"

    var shortTitle: String {
        switch self {
        case .profile: "身份与指令"
        case .model: "模型与上下文"
        case .skills: "技能管理"
        case .tools: "工具权限"
        case .team: "协作流程"
        }
    }

    var icon: String {
        switch self {
        case .profile: "person.text.rectangle"
        case .model: "slider.horizontal.3"
        case .skills: "sparkles"
        case .tools: "lock.shield"
        case .team: "person.2"
        }
    }
}

struct AssistantConfigView: View {
    let id: Int?
    var preset: String?
    @Binding var tab: AssistantTab
    var onSaved: (Agent) -> Void
    var onCancelCreate: (() -> Void)? = nil

    @EnvironmentObject private var store: Workspace

    @LocalState private var name = ""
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
        case templates
    }

    @LocalState private var subpage: Subpage?
    @LocalState private var skillName = ""
    @LocalState private var busy = true
    @LocalState private var savedBadge = false
    @LocalState private var baseline: Snapshot?
    @LocalState private var discard: DiscardRequest?
    @LocalState private var subpageEdited = false

    private struct Snapshot: Equatable {
        let name, instructions, memory, model: String
        let preferences: AssistantPreferences
        let tools: AssistantTools
    }

    private var snapshot: Snapshot {
        Snapshot(name: name, instructions: instructions, memory: memory, model: model, preferences: prefs, tools: tools)
    }
    private var edited: Bool { baseline.map { $0 != snapshot } ?? false }
    @LocalState private var issue: String?

    private var visibleTabs: [AssistantTab] {
        AssistantTab.allCases.filter { $0 != .team || ClientFeatures.isVisible(.collaboration) }
    }
    private var choice: ModelChoice? { choices.first { $0.id == model } }
    private var others: [Agent] { store.agents.filter { $0.id != id } }
    private var candidates: [Agent] { others.filter { prefs.teammates?.contains($0.id) ?? (!$0.model.hasPrefix("cli/")) } }
    private var invalidStage: Bool {
        guard ClientFeatures.isVisible(.collaboration) else { return false }
        #if DOGO_PLUGIN_COLLABORATION
        return AssistantTeamSettings.invalid(prefs, candidates)
        #else
        return false
        #endif
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let subpage {
                subpageView(subpage)
                    .onPreferenceChange(EditedForm.self) { subpageEdited = $0 }
            } else {
                tabStrip
                if model.hasPrefix("cli/") {
                    SurfaceCard(padding: 10, radius: 10, background: Color.surfaceMuted) {
                        Label("命令行助手只接收文本，包括指令和已启用的上下文。无法调用 DogO 工具或按需读取补充文档。", systemImage: "terminal")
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
                        case .team:
                            if ClientFeatures.isVisible(.collaboration) {
                                #if DOGO_PLUGIN_COLLABORATION
                                AssistantTeamSettings(prefs: $prefs, delegationEnabled: tools.delegate_task, choices: choices,
                                                      editPermissions: { tab = .tools }, candidates: candidates) { subpage = .templates }
                                #endif
                            } else {
                                profile
                            }
                        }
                    }
                    .padding(2)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .textFieldStyle(.roundedBorder)
                .disabled(busy || (id != nil && revision == nil))

                Divider().overlay(Color.hairline)

                footerBar
            }
        }
        .transformPreference(EditedForm.self) { $0 = $0 || edited }
        .confirmDiscard($discard)
        .onAppear {
            if !visibleTabs.contains(tab) { tab = .profile }
        }
        .onChange(of: visibleTabs) { _, tabs in
            if !tabs.contains(tab) { tab = .profile }
        }
        .task(id: "\(id ?? -1)-\(preset ?? "")") {
            subpage = nil
            if !visibleTabs.contains(tab) { tab = .profile }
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
                subtitle: name.isEmpty ? nil : name
            ) {
                $discard.check(subpageEdited) { subpage = nil }
            }
            AssistantExecution(agent: agentID) {
                subpage = nil
            }
        case .templates:
            if ClientFeatures.isVisible(.collaboration) {
                #if DOGO_PLUGIN_COLLABORATION
                BreadcrumbBar(
                    backTitle: "协作流程",
                    title: "流程模板"
                ) {
                    $discard.check(subpageEdited) { subpage = nil }
                }
                WorkflowLibrary(stages: $prefs.workflow, members: candidates) {
                    subpage = nil
                }
                #endif
            } else {
                EmptyView()
            }
        }
    }

    private var tabStrip: some View {
        HStack(spacing: 6) {
            ForEach(visibleTabs, id: \.self) { item in
                let active = tab == item
                Button {
                    tab = item
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: item.icon).font(.caption)
                        Text(item.shortTitle).font(.callout.weight(active ? .semibold : .regular))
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
            } else if invalidStage && ClientFeatures.isVisible(.collaboration) {
                Text("请检查协作成员、临时角色和手动流程中未完成的步骤。").font(.callout).foregroundStyle(Color.clay)
            } else if edited {
                Text("⌘S 保存当前助手的修改").font(.callout).foregroundStyle(Color.inkSecondary)
            } else if savedBadge {
                StatusPill(text: "已保存", tint: .statusSuccess, icon: "checkmark")
            } else {
                Text(choice?.label ?? "请选择可用模型")
                    .font(.callout)
                    .lineLimit(1)
                    .foregroundStyle(Color.inkSecondary)
            }
            Spacer()
            if let onCancelCreate, id == nil {
                Button("取消") { $discard.check(edited, then: onCancelCreate) }
            } else if id != nil {
                Button("重置") { $discard.check(edited) { Task { await load() } } }
                    .disabled(busy)
            }
            Button("保存") { Task { await save() } }
                .buttonStyle(.borderedProminent)
                .keyboardShortcut("s", modifiers: [.command])
                .disabled(busy || (id != nil && revision == nil) || choice == nil || invalidStage || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
    }

    @ViewBuilder private var profile: some View {
        if id == nil {
            SurfaceCard {
                HStack(spacing: 8) {
                    Text("从角色开始").font(.callout).foregroundStyle(Color.inkSecondary)
                    let roles = ClientFeatures.isVisible(.collaboration) ? ["开发", "审查", "主协调"] : ["开发", "审查"]
                    ForEach(roles, id: \.self) { role in
                        Button(role) { template(role) }
                            .buttonStyle(SoftPillStyle(active: name == role))
                    }
                    Spacer()
                }
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "基本身份")
                TextField("助手名称", text: $name)
                TextField("职责 · 其他助手会据此选择委派对象", text: $prefs.role, axis: .vertical).lineLimit(1...3)
                modelPicker
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "系统指令", subtitle: "定义助手的工作方式、交付要求与限制")
                TextField("工作方式、交付要求与限制", text: $instructions, axis: .vertical).lineLimit(3...10)
            }
        }
        #if DOGO_PLUGIN_MEMORY
        if ClientFeatures.isVisible(.memory) {
            PrivateMemoryEditor(memory: $memory)
        }
        #endif
    }

    private func template(_ role: String) {
        if name.isEmpty || ["开发", "审查", "主协调"].contains(name) { name = role }
        tools.run_command = false
        tools.auto_directory_queries = false
        tools.delegate_task = false
        switch role {
        case "开发":
            prefs.role = "阅读代码、实现改动并说明验证方法"
            tools.read_file = true
            tools.write_file = true
        case "审查":
            prefs.role = "只读审查代码，按严重性列出问题、证据与测试缺口"
            tools.read_file = true
            tools.write_file = false
            if ClientFeatures.isVisible(.memory) { tools.memory_update = false }
        default:
            if ClientFeatures.isVisible(.collaboration) {
                prefs.role = "安排实现和审查，核对变更，执行验证并汇总结论"
            }
            tools.read_file = true
            tools.write_file = true
            tools.run_command = true
            if ClientFeatures.isVisible(.collaboration) { tools.delegate_task = true }
        }
    }

    private var modelPicker: some View {
        Picker("模型", selection: Binding(get: { model }, set: { model = $0; prefs.effort = "" })) {
            if choice == nil { Text(model.isEmpty ? "请选择模型" : "\(model)（未配置）").tag(model) }
            ForEach(choices) { Text($0.label).tag($0.id) }
        }
    }

    @ViewBuilder private var tuning: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "推理模式")
                modelPicker
                Toggle("快速回复", isOn: $prefs.quick).toggleStyle(.switch)
                Text("优先简短回答，有思考选项时使用最低档。实际速度取决于模型和服务。")
                    .font(.caption).foregroundStyle(Color.inkSecondary)
                if let efforts = choice?.efforts, !efforts.isEmpty {
                    Picker("思考", selection: prefs.quick ? .constant(efforts[0]) : $prefs.effort) {
                        Text("默认").tag("")
                        ForEach(efforts, id: \.self) { Text(effortName($0)).tag($0) }
                    }.pickerStyle(.segmented).disabled(prefs.quick)
                } else {
                    Text("此模型使用服务端默认思考设置。").font(.callout).foregroundStyle(Color.inkSecondary)
                }
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: ClientFeatures.isVisible(.memory) ? "上下文与记忆" : "上下文")
                #if DOGO_PLUGIN_MEMORY
                if ClientFeatures.isVisible(.memory) {
                    MemorySources(preferences: $prefs)
                }
                #endif
                Toggle("压缩历史时附上摘录并允许重读原文", isOn: $prefs.summarize)
                Picker("历史范围", selection: $prefs.history_mode) {
                    Text("正文与同环境工具").tag("same")
                    Text("仅对话正文").tag("dialogue")
                    Text("仅本轮").tag("current")
                }.pickerStyle(.segmented)
                if prefs.history_mode != "current" {
                    numberPicker("保留历史", $prefs.history_turns, [1, 3, 6, 12, 24, 50, 100, 200], "轮", "全部历史")
                }
                Text("仅在助手、模型、服务地址和工作目录均一致时沿用旧工具记录。切换后仍会共享可见的对话正文。")
                    .font(.caption).foregroundStyle(Color.inkSecondary)
                numberPicker("上下文窗口", $prefs.context_kib, [8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096], "KiB", "不额外限制")
                Text("按指令、工具和消息的近似字节数裁剪发给模型的内容，保留完整的本地记录。")
                    .font(.caption).foregroundStyle(Color.inkSecondary).fixedSize(horizontal: false, vertical: true)
            }
        }
    }

    @ViewBuilder private var skills: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                Toggle("允许读取工作目录中的文件和技能", isOn: $tools.read_file)
                Picker("Skill", selection: $prefs.skill_mode) {
                    Text("自动发现").tag("auto")
                    Text("仅所选").tag("selected")
                    Text("固定载入").tag("pinned")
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
        let selective = ["selected", "pinned"].contains(prefs.skill_mode)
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
                    Text("勾选并保存后，此助手可跨项目使用，包括普通会话。依赖也需勾选，内容会发送给所选模型。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
                let items = store.skills.filter { $0.global == global && (ClientFeatures.isVisible(.collaboration) || $0.kind != "workflow") }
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
                                Text("请同时勾选依赖，否则助手无法载入此技能。").font(.caption).foregroundStyle(Color.clay)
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
        case "pinned": return "每次任务载入所选技能。正文过长时，提示助手按需读取。"
        case "selected": return "只提供所选技能的摘要，可输入 $名称 指定载入。"
        default: return "自动发现项目技能和已勾选的全局技能，助手按需载入。"
        }
    }

    private func skillBinding(_ name: String) -> Binding<Bool> {
        Binding(get: { prefs.skills.contains(name) }, set: { value in
            if value { prefs.skills.insert(name) } else { prefs.skills.remove(name) }
        })
    }

    @ViewBuilder private var fixedMembers: some View {
        Toggle("手动指定固定助手", isOn: Binding(get: { prefs.teammates != nil }, set: {
            prefs.teammates = $0 ? Set(candidates.map(\.id)) : nil
        }))
        Text("默认允许其他非命令行助手。CLI 助手须手动勾选。任务文本会发送给所选助手的模型服务。")
            .font(.caption).foregroundStyle(Color.inkSecondary)
        if prefs.teammates != nil {
            ForEach(others) { agent in
                Toggle(agent.name + " · " + (agent.role?.isEmpty == false ? agent.role! : agent.model), isOn: Binding(
                    get: { prefs.teammates?.contains(agent.id) == true },
                    set: { if $0 { prefs.teammates?.insert(agent.id) } else { prefs.teammates?.remove(agent.id) } }))
                    .disabled(prefs.workflow.contains { $0.agent_id == agent.id })
                    .help("已被手动流程使用的成员，需先从对应步骤移除。")
            }
        }
    }

    @ViewBuilder private var permissions: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "内置工具与执行范围", subtitle: "工具权限随助手生效，适用于所有项目和普通会话。")
                Toggle("读取工作目录中的文件", isOn: $tools.read_file)
                Toggle("写入工作目录中的文件", isOn: $tools.write_file)
                Toggle("申请执行本地命令", isOn: $tools.run_command)
                if tools.run_command {
                    Toggle("自动放行当前目录查询", isOn: $tools.auto_directory_queries)
                        .padding(.leading, 18)
                    Text("限 pwd、ls、ls -a、ls -l、ls -la、ls -al。未隔离的宿主命令以当前用户权限运行，可访问工作目录外的文件。")
                        .font(.caption).foregroundStyle(Color.inkSecondary).padding(.leading, 18)
                }
                #if DOGO_PLUGIN_MEMORY
                if ClientFeatures.isVisible(.memory) {
                    MemoryPermission(allowed: $tools.memory_update)
                }
                #endif
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                Toggle("委派子任务", isOn: $tools.delegate_task)
                Text(ClientFeatures.isVisible(.collaboration)
                     ? "允许调用固定助手，也允许按协作设置分工。可写任务需要隔离副本和交付检查。"
                     : "允许向固定助手发起单次只读咨询。只能读取双方共同授权的文件，不能执行命令或再次委派。")
                    .font(.caption).foregroundStyle(Color.inkSecondary)
                if tools.delegate_task {
                    if others.isEmpty {
                        Text("还没有其他固定助手。").font(.caption).foregroundStyle(Color.inkSecondary)
                    } else {
                        fixedMembers
                    }
                }
            }
        }
        SurfaceCard {
            HStack {
                VStack(alignment: .leading, spacing: 4) {
                    SectionHeading(title: "命令安全隔离与临时授权")
                    if id == nil {
                        Text(ClientFeatures.isVisible(.collaboration)
                             ? "创建助手后可设置命令隔离、自动放行和协作授权。"
                             : "创建助手后可设置命令隔离、自动放行和临时授权。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                    } else {
                        Text("配置沙箱隔离、前台远端执行、自动放行名单及撤销临时授权。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                }
                Spacer()
                if let id {
                    Button { subpage = .execution(id) } label: {
                        Label("助手执行设置与临时授权", systemImage: "lock.shield")
                    }
                    .buttonStyle(SoftPillStyle(tint: .clay))
                }
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 8) {
                SectionHeading(title: "MCP 服务摘要", subtitle: "在左侧「MCP 服务」管理此助手的连接与逐项授权。")
                if servers.isEmpty {
                    Text("此助手暂未绑定 MCP 服务。").font(.callout).foregroundStyle(Color.inkSecondary)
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
            if let id {
                let path = "agents/\(id)"
                let detail: Agent = try await store.api.read(path)
                let permissions: AssistantTools = try await store.api.read(path + "/tools")
                let bindings: Servers = try await store.api.read(path + "/mcp/servers")
                try Task.checkCancellation()
                tools = permissions
                servers = bindings.servers
                name = detail.name
                instructions = detail.instructions ?? ""
                memory = detail.memory ?? ""
                prefs = detail.preferences ?? AssistantPreferences()
                model = detail.model
                revision = detail.revision
            } else {
                name = ""
                instructions = ""
                memory = ""
                revision = nil
                prefs = AssistantPreferences()
                tools = AssistantTools()
                servers = []
                model = preset ?? choices.first { $0.id == store.selected?.model }?.id ?? choices.first?.id ?? ""
                if let preset {
                    name = preset == "cli/grok" ? "Grok" : "WorkBuddy"
                    prefs.history_mode = "dialogue"
                    prefs.skill_mode = "off"
                    prefs.teammates = []
                }
            }
            baseline = snapshot
            await store.refreshSkills()
        } catch { if !Task.isCancelled { issue = error.localizedDescription } }
    }

    private func save() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let saved = try await store.saveAgent(id: id, revision: revision, name: name, model: model,
                                                  instructions: instructions, memory: memory, preferences: prefs, tools: tools)
            baseline = snapshot
            if id == nil {
                store.select(nil, agent: saved.id, project: store.project)
                onSaved(saved)
                return
            }
            // 保存同时更新助手和工具权限，响应只带助手版本。重新读取权限及其版本，
            // 避免下次提交旧版本，或把旧权限套在其他窗口刚写入的新版本上。
            revision = nil
            onSaved(saved)
            do {
                tools = try await store.api.read("agents/\(saved.id)/tools")
            } catch {
                issue = "助手已保存，但权限刷新失败。请重置后继续编辑。"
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

func effortName(_ value: String) -> String {
    ["on": "开启", "off": "关闭", "low": "低", "medium": "中", "high": "高", "max": "最高"][value] ?? "默认"
}

func numberPicker(_ label: String, _ value: Binding<Int>, _ options: [Int], _ unit: String, _ zero: String) -> some View {
    Picker(label, selection: value) {
        Text(zero).tag(0)
        ForEach(Set(options + [value.wrappedValue]).filter { $0 > 0 }.sorted(), id: \.self) { n in
            Text("\(n) \(unit)").tag(n)
        }
    }
}

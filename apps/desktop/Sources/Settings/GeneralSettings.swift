import SwiftUI

enum GeneralTab: String, CaseIterable {
    case model = "调度模型"
    case profile = "指令与调度"
    case experience = "经验库"
    case skills = "技能管理"

    var icon: String {
        switch self {
        case .model: "cube"
        case .profile: "doc.text"
        case .experience: "books.vertical"
        case .skills: "sparkles"
        }
    }
}

struct GeneralSettings: View {
    // 这些偏好和权限共用一个版本化的保存接口，读取完整快照，避免覆盖未显示的字段。
    enum Section { case general, access, tools }
    let id: Int
    let section: Section
    let navigate: (SettingsPage) -> Void
    @LocalState private var tab = GeneralTab.model

    @EnvironmentObject private var store: Workspace

    @LocalState private var instructions = ""
    @LocalState private var memory = ""
    @LocalState private var revision: Int?
    @LocalState private var model = ""
    @LocalState private var choices = [ModelChoice]()
    @LocalState private var prefs = AssistantPreferences()
    @LocalState private var tools = AssistantTools()

    private struct SkillTarget: Identifiable, Equatable {
        let global: Bool
        var name: String?
        let id = UUID()
    }
    @LocalState private var subpage: SkillTarget?
    @LocalState private var skillName = ""
    @LocalState private var showSearchHelp = false
    @LocalState private var busy = true
    @LocalState private var savedBadge = false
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

    // 调度模型、提示词和技能共享同一份草稿，经验编辑器单独保存。
    private var selectedTab: Binding<GeneralTab> {
        Binding(get: { tab }, set: { next in
            guard tab != next else { return }
            $discard.check(tab == .experience && subpageEdited) {
                subpageEdited = false
                tab = next
            }
        })
    }

    private var choice: ModelChoice? { choices.first { $0.id == model } }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            switch section {
            case .general:
                if let subpage {
                    skillEditor(subpage)
                        .onPreferenceChange(EditedForm.self) { subpageEdited = $0 }
                } else {
                    SettingsTabs(items: GeneralTab.allCases, selection: selectedTab, icon: { $0.icon }, busy: busy)
                    if tab == .experience {
                        ExperienceLibrary()
                            .onPreferenceChange(EditedForm.self) { subpageEdited = $0 }
                    } else {
                        form
                    }
                }
            case .access, .tools:
                form
            }
        }
        .transformPreference(EditedForm.self) { $0 = $0 || edited }
        .confirmDiscard($discard)
        .task(id: id) {
            subpage = nil
            await load()
        }
    }

    @ViewBuilder private var form: some View {
        if model.hasPrefix("cli/") && (section != .general || tab != .profile) {
            Label("命令行模型只支持文本，无法使用 DogO 工具或读取补充文档。", systemImage: "terminal")
                .font(.callout)
                .foregroundStyle(Color.inkSecondary)
        }
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                switch section {
                case .general:
                    switch tab {
                    case .model: tuning
                    case .profile: profile
                    case .skills: skills
                    case .experience: EmptyView()
                    }
                case .access:
                    PermissionPanel()
                    historyAccess
                case .tools: builtInTools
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

    @ViewBuilder private func skillEditor(_ target: SkillTarget) -> some View {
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
    }

    private var footerBar: some View {
        HStack(spacing: 10) {
            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled).lineLimit(2)
            } else if choice == nil && !busy && (section != .general || tab != .model) {
                Button("选择调度模型") {
                    if section == .general { tab = .model } else { navigate(.general) }
                }.buttonStyle(.link)
            } else if savedBadge && !edited {
                StatusPill(text: "已保存", tint: .statusSuccess, icon: "checkmark")
            }
            Spacer()
            Button(edited ? "撤销修改" : "重新加载") { $discard.check(edited) { Task { await load() } } }
                .buttonStyle(SoftPillStyle())
                .disabled(busy)
            Button("保存") { Task { await save() } }
                .buttonStyle(PrimaryPillStyle())
                .keyboardShortcut("s", modifiers: [.command])
                .help("保存设置 ⌘S")
                .disabled(!edited || busy || revision == nil || choice == nil)
        }
    }

    @ViewBuilder private var profile: some View {
        SurfaceCard(padding: 16) {
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 8) {
                    Label("系统提示词", systemImage: "text.bubble")
                        .font(.headline)
                        .foregroundStyle(Color.ink, Color.clay)
                    Spacer()
                    Text("适用于所有对话").font(.callout).foregroundStyle(Color.inkSecondary)
                }
                TextField("系统提示词", text: $instructions,
                          prompt: Text("例如，用中文回答，先给结论，再列出依据。").foregroundColor(.inkSecondary.opacity(0.8)), axis: .vertical)
                    .textFieldStyle(.plain)
                    .lineLimit(4...10)
                    .padding(12)
                    .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline))
                    .accessibilityLabel("系统提示词")
            }
        }
        SupervisionSettings()
    }

    @ViewBuilder private var tuning: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Label("调度模型", systemImage: "cube")
                        .font(.headline)
                        .foregroundStyle(Color.ink, Color.clay)
                    Spacer()
                    SettingsChoice(title: "模型", icon: "cube",
                                   value: choice?.sourcedName ?? (model.isEmpty ? "请选择模型" : "\(model)（未配置）"),
                                   items: choices, selected: model, name: { $0.sourcedName }) { item in
                        model = item.id
                        prefs.effort = ""
                    }
                }
                let efforts = EffortScale(choice).values
                if !efforts.isEmpty {
                    Picker("思考强度", selection: $prefs.effort) {
                        ForEach(efforts, id: \.self) { Text(effortName($0)).tag($0) }
                    }.pickerStyle(.segmented)
                }
                if choice == nil {
                    Label(choices.isEmpty ? "请先连接并启用模型。" : "当前模型不可用，请重新选择。", systemImage: "exclamationmark.triangle")
                        .font(.callout).foregroundStyle(Color.statusWarning)
                } else if !store.schedulingEnabled {
                    Text("执行策略已关闭。这个模型会直接回答，你也可以在对话中另选模型。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                } else if !model.hasPrefix("cli/") {
                    Text("这个模型负责与你对话、分派任务和汇总结果。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                }
            }
        }
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Label("执行模型", systemImage: "square.stack.3d.up")
                        .font(.headline).foregroundStyle(Color.ink, Color.clay)
                    Spacer()
                    Button("管理模型连接") { navigate(.models) }.buttonStyle(SoftPillStyle())
                }
                if store.schedulingEnabled && !model.hasPrefix("cli/") {
                    Text("调度 Agent 会根据任务选择已启用的模型，按需安排多个 Agent 协作。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                }
                if !choices.isEmpty {
                    HStack(spacing: 10) {
                        Text("已启用 \(choices.count) 个模型").font(.callout.weight(.medium))
                        Text(choices.prefix(4).map(\.menuName).joined(separator: "、") + (choices.count > 4 ? " 等" : ""))
                            .lineLimit(1).foregroundStyle(Color.inkSecondary).font(.callout)
                    }
                }
            }
        }
    }

    @ViewBuilder private var skills: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                Picker("技能授权", selection: $prefs.skill_mode) {
                    Text("项目与已选全局技能").tag("auto")
                    Text("仅所选").tag("selected")
                    Text("关闭").tag("off")
                }.pickerStyle(.segmented)
                if !tools.read_file && prefs.skill_mode != "off" {
                    HStack(spacing: 8) {
                        Label("使用技能需要读取文件的权限。", systemImage: "lock")
                            .foregroundStyle(Color.inkSecondary)
                        Button("管理文件权限") { navigate(.permissions) }.buttonStyle(.link)
                    }.font(.callout)
                } else if let skillExplanation {
                    Text(skillExplanation).font(.callout).foregroundStyle(Color.inkSecondary)
                }
                HStack(spacing: 8) {
                    Button("安装全局技能") { subpage = SkillTarget(global: true) }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                    Button("安装项目技能") { subpage = SkillTarget(global: false) }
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
                            TextField("其他目录中的技能名称", text: $skillName)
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
                let projectTitle = store.selectedSpace == nil ? "项目技能" : "项目技能 · " + store.spaceLabel
                Label(global ? "全局技能" : projectTitle, systemImage: global ? "globe" : "folder")
                    .font(.headline).lineLimit(1)
                let items = store.skills.filter { $0.global == global }
                if global && !items.isEmpty {
                    Text("勾选的技能可用于所有项目和普通会话。使用时，技能内容会发送给相应模型。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
                if items.isEmpty {
                    let emptyProject = store.selectedSpace == nil ? "选择工作目录后，可管理该项目的技能。" : "尚未安装项目技能"
                    Text(global ? "尚未安装全局技能" : emptyProject)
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
                                subpage = SkillTarget(global: global, name: targetName)
                            }
                            .buttonStyle(SoftPillStyle())
                        }
                        Text(skill.kindName + " · " + skill.description)
                            .font(.callout).foregroundStyle(Color.inkSecondary)
                        if let issue = skill.issue { Text(issue).font(.caption).foregroundStyle(Color.statusDanger) }
                        if (global || selective) && prefs.skills.contains(skill.name) {
                            let missing = skill.dependencies.subtracting(prefs.skills).sorted()
                            if !missing.isEmpty {
                                Text("还需勾选 " + missing.joined(separator: "、"))
                                    .font(.caption).foregroundStyle(Color.clay)
                            }
                        }
                        DisclosureGroup("技能详情") {
                            VStack(alignment: .leading, spacing: 4) {
                                if let value = skill.version, !value.isEmpty { Text("版本 " + value) }
                                if let deps = skill.requires, !deps.isEmpty { Text("依赖 " + deps.joined(separator: "、")) }
                                Text(verbatim: skill.path).textSelection(.enabled)
                            }.frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                }
            }
        }
    }

    private var skillExplanation: String? {
        switch prefs.skill_mode {
        case "off": return "DogO 不会自动查找或加载技能。文件读取权限不变。"
        case "selected": return "输入 $技能名，可指定使用已勾选的技能。"
        default: return nil
        }
    }

    private func skillBinding(_ name: String) -> Binding<Bool> {
        Binding(get: { prefs.skills.contains(name) }, set: { value in
            if value { prefs.skills.insert(name) } else { prefs.skills.remove(name) }
        })
    }

    private var historyAccess: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    SectionHeading(title: "历史访问权限")
                    Spacer()
                    Picker("模型可以查看", selection: $prefs.history_mode) {
                        Text("对话和工具记录").tag("same")
                        Text("仅对话正文").tag("dialogue")
                        Text("仅本轮").tag("current")
                    }
                    .pickerStyle(.segmented).labelsHidden().frame(maxWidth: 410)
                }
                if prefs.history_mode == "same" {
                    Text("只有模型、服务地址和工作目录都相同时，才会沿用工具记录。切换后只共享对话正文。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                } else {
                    Text(prefs.history_mode == "current" ? "模型只看到本轮内容，本地历史记录会保留。" : "模型可查看之前的对话，看不到工具记录。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }
        }
    }

    private var builtInTools: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "内置工具", subtitle: "所有项目和普通会话共用这些权限。")
                Toggle("读取工作目录中的文件", isOn: $tools.read_file)
                Toggle("写入工作目录中的文件", isOn: $tools.write_file)
                Toggle("联网搜索", isOn: $tools.webSearchEnabled)
                    .disabled(tools.web_search_configured != true)
                if tools.web_search_configured == true {
                    Text("只读模式下也可搜索。搜索词和筛选条件会发给外部服务，请仅使用公开信息。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                } else {
                    HStack(spacing: 6) {
                        Text("尚未连接搜索服务。").foregroundStyle(Color.inkSecondary)
                        Button("如何连接") { showSearchHelp.toggle() }
                            .buttonStyle(.link)
                            .popover(isPresented: $showSearchHelp) {
                                VStack(alignment: .leading, spacing: 10) {
                                    Text("请在数据目录中配置 web-search.json，然后重启 DogO。")
                                        .fixedSize(horizontal: false, vertical: true)
                                    Button("打开数据目录") { NSWorkspace.shared.open(store.service.root) }
                                        .buttonStyle(SoftPillStyle())
                                }.font(.callout).frame(width: 264).padding(14)
                            }
                    }.font(.caption)
                }
                Toggle("自动操作电脑", isOn: $tools.computer_use)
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
            try Task.checkCancellation()
            tools = permissions
            instructions = detail.instructions ?? ""
            memory = detail.memory ?? ""
            prefs = detail.preferences ?? AssistantPreferences()
            model = detail.model
            revision = detail.revision
            baseline = snapshot
            if section == .general {
                if let policy: Supervision.PolicyStatus = try? await store.api.read("supervisor/policy"), !Task.isCancelled {
                    store.schedulingEnabled = policy.enabled
                }
                await store.refreshSkills()
            }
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
                issue = "设置已保存，但无法读取最新权限。请重新加载。"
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

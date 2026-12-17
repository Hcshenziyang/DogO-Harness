import SwiftUI

enum AssistantTab: String, CaseIterable {
    case profile = "身份", model = "模型", skills = "技能", tools = "权限", team = "协作"
}

struct AssistantEditor: View {
    let id: Int?
    var preset: String?
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState var tab: AssistantTab = .profile
    @LocalState private var name = ""
    @LocalState private var instructions = ""
    @LocalState private var memory = ""
    @LocalState private var revision: Int?
    @LocalState private var model = ""
    @LocalState private var choices = [ModelChoice]()
    @LocalState private var prefs = AssistantPreferences()
    @LocalState private var tools = AssistantTools()
    @LocalState private var servers = [Server]()
    private struct SkillTarget: Identifiable {
        let global: Bool
        var name: String?
        let id = UUID()
    }
    @LocalState private var library = false
    @LocalState private var editingSkill: SkillTarget?
    @LocalState private var skillName = ""
    @LocalState private var busy = true
    @LocalState private var executionOpen = false
    @LocalState private var issue: String?

    private var choice: ModelChoice? { choices.first { $0.id == model } }
    private var others: [Agent] { store.agents.filter { $0.id != id } }
    private var candidates: [Agent] { others.filter { prefs.teammates?.contains($0.id) ?? (!$0.model.hasPrefix("cli/")) } }
    private var invalidStage: Bool {
        if prefs.auto_split && candidates.isEmpty && !prefs.allow_temporary { return true }
        return prefs.workflow.contains { stage in
            if stage.task.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
            if let role = stage.temporary {
                return !prefs.allow_temporary || role.role.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || (!role.model.isEmpty && !prefs.temporary_models.contains(role.model))
            }
            return !candidates.contains { $0.id == stage.agent_id }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Mark()
                Text(id == nil ? "新建助手" : "编辑助手").font(.title2.bold())
                if !name.isEmpty { Text(name).lineLimit(1).foregroundStyle(.secondary) }
                Spacer()
                if busy { ProgressView().controlSize(.small) }
            }
            Picker("助手设置", selection: $tab) {
                ForEach(AssistantTab.allCases, id: \.self) { tab in Text(tab.rawValue).tag(tab) }
            }.labelsHidden().pickerStyle(.segmented)
            if model.hasPrefix("cli/") {
                Text("命令行助手只接收文本，包括指令和已启用的上下文。无法调用 DogO 工具或按需读取补充文档。")
                    .font(.callout).foregroundStyle(.secondary)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    switch tab {
                    case .profile: profile
                    case .model: tuning
                    case .skills: skills
                    case .tools: permissions
                    case .team: team
                    }
                }.padding(5).frame(maxWidth: .infinity, alignment: .leading)
            }.textFieldStyle(.roundedBorder).disabled(busy)
            Divider()
            HStack {
                if let issue { Text(issue).foregroundStyle(.red).textSelection(.enabled).lineLimit(3) }
                else if choices.isEmpty && !busy { Text("先在全局模型中配置可用模型。") }
                else if invalidStage { Text("请检查协作成员、临时角色和手动流程中未完成的步骤。").foregroundStyle(Color.clay) }
                else { Text(choice?.label ?? "请选择可用模型").lineLimit(1).foregroundStyle(.secondary) }
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("保存") { Task { await save() } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(busy || (id != nil && revision == nil) || choice == nil || invalidStage || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }.padding(26).frame(width: 726, height: min(620,(NSScreen.main?.visibleFrame.height ?? 760)-105)).background(Color.paper)
            .interactiveDismissDisabled(busy).task { await load() }
    }

    @ViewBuilder private var profile: some View {
        if id == nil {
            HStack {
                Text("从角色开始").foregroundStyle(.secondary)
                ForEach(["开发", "审查", "主协调"], id: \.self) { role in
                    Button(role) { template(role) }
                }
            }
        }
        TextField("助手名称", text: $name)
        TextField("职责 · 其他助手会据此选择协作者", text: $prefs.role, axis: .vertical).lineLimit(1...3)
        modelPicker
        Text("指令").font(.headline)
        TextField("工作方式、交付要求与限制", text: $instructions, axis: .vertical).lineLimit(3...10)
        Text("私有记忆 · \(memory.count) / 4000").foregroundStyle(.secondary)
        TextField("供此助手在不同会话中参考", text: $memory, axis: .vertical).lineLimit(2...6)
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
            tools.memory_update = false
        default:
            prefs.role = "安排实现和审查，核对变更，执行验证并汇总结论"
            tools.read_file = true
            tools.write_file = true
            tools.run_command = true
            tools.delegate_task = true
        }
    }

    private var modelPicker: some View {
        Picker("模型", selection: Binding(get: { model }, set: { model = $0; prefs.effort = "" })) {
            if choice == nil { Text(model.isEmpty ? "请选择模型" : "\(model)（未配置）").tag(model) }
            ForEach(choices) { Text($0.label).tag($0.id) }
        }
    }

    @ViewBuilder private var tuning: some View {
        modelPicker
        Toggle("快速回复", isOn: $prefs.quick).toggleStyle(.switch)
        Text("优先简短回答，有思考选项时使用最低档。实际速度取决于模型和服务。").font(.callout).foregroundStyle(.secondary)
        if let efforts = choice?.efforts, !efforts.isEmpty {
            Picker("思考", selection: prefs.quick ? .constant(efforts[0]) : $prefs.effort) {
                Text("默认").tag("")
                ForEach(efforts, id: \.self) { Text(effortName($0)).tag($0) }
            }.pickerStyle(.segmented).disabled(prefs.quick)
        } else {
            Text("此模型使用服务端默认思考设置。").foregroundStyle(.secondary)
        }
        Divider()
        Text("上下文与任务预算").font(.headline)
        Toggle("读取个人共享记忆 · personal/MEMORY.md", isOn: $prefs.personal_notes)
        Toggle("读取项目笔记，跨会话复用", isOn: $prefs.project_notes)
        Toggle("压缩历史时附上摘录并允许重读原文", isOn: $prefs.summarize)
        Picker("历史范围", selection: $prefs.history_mode) {
            Text("正文与同环境工具").tag("same")
            Text("仅对话正文").tag("dialogue")
            Text("仅本轮").tag("current")
        }.pickerStyle(.segmented)
        if prefs.history_mode != "current" {
            budget("保留历史", $prefs.history_turns, [1, 3, 6, 12, 24, 50, 100, 200], "轮", "全部历史")
        }
        Text("仅在助手、模型、服务地址和工作目录均一致时沿用旧工具记录。切换后仍会共享可见的对话正文。")
            .font(.caption).foregroundStyle(.secondary)
        budget("输入上限", $prefs.context_kib, [8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096], "KiB", "不额外限制")
        budget("并发请求上限", $prefs.max_parallel, [1,2,3,4,8,16], "个", "服务默认")
        budget("每项限时", $prefs.timeout_seconds, [30,60,120,300,600,1800,3600], "秒", "服务默认")
        budget("Token 上限", $prefs.token_limit, [4096,16384,65536,131072,262144,524288], "个", "服务默认")
        budget("模型调用上限", $prefs.step_limit, [1, 3, 6, 12, 24, 48, 64, 128, 256], "次", "服务默认")
        Text("只裁剪发给模型的内容，保留本地记录。输入上限按指令、工具和消息的近似字节数计算。流程也受服务总步数限制。")
            .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
    }

    private func budget(_ label: String, _ value: Binding<Int>, _ options: [Int], _ unit: String, _ zero: String) -> some View {
        Picker(label, selection: value) {
            Text(zero).tag(0)
            ForEach(Set(options + [value.wrappedValue]).filter { $0 > 0 }.sorted(), id: \.self) { n in
                Text("\(n) \(unit)").tag(n)
            }
        }
    }

    @ViewBuilder private var skills: some View {
        Toggle("允许读取工作目录中的文件和技能", isOn: $tools.read_file)
        Picker("Skill", selection: $prefs.skill_mode) {
            Text("自动发现").tag("auto")
            Text("仅所选").tag("selected")
            Text("固定载入").tag("pinned")
            Text("关闭").tag("off")
        }.pickerStyle(.segmented)
        Text(!tools.read_file ? "未授权读取文件，运行时不会载入技能。" : skillExplanation)
            .font(.callout).foregroundStyle(.secondary)
        HStack {
            Button("安装全局技能") { editingSkill = SkillTarget(global: true) }
            Button("安装项目技能") { editingSkill = SkillTarget(global: false) }
                .disabled(store.selectedSpace == nil)
            Spacer()
            Button("刷新") { Task { await store.refreshSkills() } }
        }
        .sheet(item: $editingSkill) { target in SkillManager(global: target.global, existing: target.name) }
        if let issue = store.skillIssue { Text(issue).foregroundStyle(.red) }
        let selective = ["selected", "pinned"].contains(prefs.skill_mode)
        skillSection(global: true, selective: selective)
        skillSection(global: false, selective: selective)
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

    @ViewBuilder private func skillSection(global: Bool, selective: Bool) -> some View {
        Divider()
        Label(global ? "全局技能" : "项目技能 · " + store.spaceLabel, systemImage: global ? "globe" : "folder")
            .font(.headline).lineLimit(1)
        if global {
            Text("勾选并保存后，此助手可跨项目使用，包括普通会话。依赖也需勾选，内容会发送给所选模型。")
                .font(.callout).foregroundStyle(.secondary)
        }
        let items = store.skills.filter { $0.global == global }
        if items.isEmpty { Text(global ? "尚未安装全局技能" : "当前没有可用的项目技能").foregroundStyle(.secondary) }
        ForEach(items) { skill in
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    if selective || global { Toggle("$" + skill.name, isOn: skillBinding(skill.name)) }
                    else { Text("$" + skill.name).bold() }
                    Spacer()
                    Button("管理") {
                        editingSkill = SkillTarget(global: global, name: global ? String(skill.name.dropFirst("global/".count)) : skill.name)
                    }
                }
                Text(skill.kindName + " · " + skill.description).foregroundStyle(.secondary)
                Text(skill.path).font(.caption).textSelection(.enabled)
                if let value = skill.version, !value.isEmpty { Text(value).font(.caption.monospaced()) }
                if let issue = skill.issue { Text(issue).foregroundStyle(.red) }
                if let deps = skill.requires, !deps.isEmpty {
                    Text("依赖 · " + deps.joined(separator: "、")).font(.caption).foregroundStyle(.secondary)
                    if (global || selective) && prefs.skills.contains(skill.name) && !skill.dependencies.isSubset(of: prefs.skills) {
                        Text("请同时勾选依赖，否则助手无法载入此技能。").font(.caption).foregroundStyle(Color.clay)
                    }
                }
            }
        }
    }

    private var skillExplanation: String {
        switch prefs.skill_mode {
        case "off": return "关闭自动发现、提示注入及 load_skill。文件读取仍受权限设置控制。"
        case "pinned": return "每次任务载入所选技能。超过正文预算时，提示助手按需读取。"
        case "selected": return "只提供所选技能的摘要，可输入 $名称 指定载入。"
        default: return "自动发现项目技能和已勾选的全局技能，助手按需载入。"
        }
    }

    private func skillBinding(_ name: String) -> Binding<Bool> {
        Binding(get: { prefs.skills.contains(name) }, set: { value in
            if value { prefs.skills.insert(name) } else { prefs.skills.remove(name) }
        })
    }

    @ViewBuilder private var permissions: some View {
        if let id {
            Button { executionOpen = true } label: { Label("助手执行设置与临时授权", systemImage: "lock.shield") }
                .sheet(isPresented: $executionOpen) { AssistantExecution(agent: id) }
        } else {
            Text("创建助手后可设置命令隔离、自动放行和协作授权。").font(.caption).foregroundStyle(.secondary)
        }
        Text("工具权限随助手生效，适用于所有项目和普通会话。").font(.caption).foregroundStyle(.secondary)
        Toggle("读取工作目录中的文件", isOn: $tools.read_file)
        Toggle("写入工作目录中的文件", isOn: $tools.write_file)
        Toggle("申请执行本地命令", isOn: $tools.run_command)
        if tools.run_command {
            Toggle("自动放行当前目录查询", isOn: $tools.auto_directory_queries)
            Text("限 pwd、ls、ls -a、ls -l、ls -la、ls -al。未隔离的宿主命令以当前用户权限运行，可访问工作目录外的文件。")
                .font(.callout).foregroundStyle(.secondary)
        }
        Toggle("更新私有记忆和补充文档", isOn: $tools.memory_update)
        Toggle("委派子任务", isOn: $tools.delegate_task)
        Divider()
        Text("MCP 服务").font(.headline)
        ForEach(servers) { server in
            Text("\(server.name) · \(server.connected ? "已连接" : "已断开") · 已授权 \(server.enabled_tools.count) 个工具")
        }
        Text("在「设置 → MCP 服务」管理此助手的服务与逐项授权。").font(.callout).foregroundStyle(.secondary)
    }

    @ViewBuilder private var team: some View {
        Toggle("允许作为核心助手调度协作", isOn: $tools.delegate_task)
        Text("会话中选中的助手负责分工、复核和统一回复。关闭委派后仍能独立使用技能。")
            .font(.callout).foregroundStyle(.secondary)
        if tools.delegate_task {
            temporaryAccess
            if !others.isEmpty { fixedMembers }
            Divider()
            workflowSettings
        }
    }

    @ViewBuilder private var temporaryAccess: some View {
        Toggle("允许按需创建临时助手", isOn: $prefs.allow_temporary)
            .disabled(prefs.workflow.contains { $0.temporary != nil })
        if prefs.allow_temporary {
            Text("普通对话按需分工。临时角色只在本轮使用，默认跟随本轮模型，不继承私有记忆，不能再次委派。")
                .font(.callout).foregroundStyle(.secondary)
            DisclosureGroup("允许临时助手另选的模型 · \(prefs.temporary_models.count)") {
                VStack(alignment: .leading, spacing: 8) {
                    Text("选中后，任务内容可能交给对应的模型服务。").font(.caption)
                    ForEach(choices.filter { !$0.id.hasPrefix("cli/") }) { option in
                        Toggle(option.label, isOn: Binding(get: { prefs.temporary_models.contains(option.id) }, set: {
                            if $0 { prefs.temporary_models.insert(option.id) } else { prefs.temporary_models.remove(option.id) }
                        }))
                    }
                    ForEach(prefs.temporary_models.subtracting(choices.map(\.id)).sorted(),id:\.self) { missing in
                        Button("移除不可用的模型 · " + missing) { prefs.temporary_models.remove(missing) }
                    }
                }.padding(.top, 8).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        Text("协作读写使用独立副本。子任务的命令和 MCP 默认关闭，须由主助手和子助手共同授权。")
            .font(.callout).foregroundStyle(.secondary)
    }

    @ViewBuilder private var fixedMembers: some View {
        Toggle("手动指定固定助手", isOn: Binding(get: { prefs.teammates != nil }, set: {
            prefs.teammates = $0 ? Set(candidates.map(\.id)) : nil
        }))
        Text("默认允许其他非命令行助手参与。委派给本机 CLI 需要在这里手动勾选，任务文本可能发送给外部服务。")
            .font(.callout).foregroundStyle(.secondary)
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

    @ViewBuilder private var workflowSettings: some View {
        Picker("拆分方式", selection: $prefs.auto_split) {
            Text("手动编排").tag(false)
            Text("主助手自动拆分").tag(true)
        }.pickerStyle(.segmented)
        if !prefs.auto_split {
            HStack {
                Text("协作流程").font(.headline)
                Spacer()
                Button("流程模板") { library=true }
                    .sheet(isPresented:$library) { WorkflowLibrary(stages:$prefs.workflow,members:candidates) }
                Menu("添加步骤") {
                    if prefs.allow_temporary {
                        Button("临时助手") { prefs.workflow.append(WorkflowStage(agent_id: nil, task: "", read_only: true, temporary: TemporaryRole())) }
                    }
                    ForEach(candidates) { member in
                        Button(member.name) { prefs.workflow.append(WorkflowStage(agent_id: member.id, task: "", read_only: true)) }
                    }
                }.fixedSize().disabled((candidates.isEmpty && !prefs.allow_temporary) || prefs.workflow.count >= 8)
            }
            Text("可按顺序、并行组或指定依赖执行。指定依赖时，仅等待选中的任务，留空表示独立执行。").font(.callout).foregroundStyle(.secondary)
        } else {
            Text("发送时打开协作流程，核心助手根据目标、技能和授权成员安排最多 8 步。直接引用流程型技能可按指定步骤执行。").font(.callout).foregroundStyle(.secondary)
        }
        budget("委派层级", $prefs.max_depth, [1,2], "层", "仅直接委派")
        Text("二级顾问限只读。主助手和发起咨询的助手都要开启第二层。").font(.caption).foregroundStyle(.secondary)
        Toggle("每项使用临时 Git 工作树和独立分支", isOn: $prefs.git_worktrees)
        Text("从当前目录快照建临时仓库，每项独立提交，合并后清理。原仓库的分支和索引保持不变。").font(.caption).foregroundStyle(.secondary)
        Toggle("审查通过后仅预览，由我选择文件和变更段写回", isOn: $prefs.preview_only)
        Picker("合并冲突处理", selection: $prefs.resolver) {
            Text("保留候选，等待人工处理").tag(Optional<Int>.none)
            ForEach(candidates) { Text($0.name + " 解决后重新验证").tag(Optional($0.id)) }
        }
        TextField("写回前验证命令，如 cargo test --locked", text: $prefs.verification)
        Text("变更先在隔离副本验证，命令须获得授权且成功退出。留空只做模型审查。审查须明确通过才能写回。").font(.caption).foregroundStyle(.secondary)
        Toggle("随流程附上最近对话正文", isOn: $prefs.share_dialogue)
            .disabled(prefs.history_mode == "current")
        if prefs.share_dialogue && prefs.history_mode != "current" {
            Text("向所有流程参与者的模型提供最近最多 3 轮可见问答，合计最多 8 KiB。工具记录和私有记忆不随附。")
                .font(.caption).foregroundStyle(.secondary)
        }
        if !prefs.auto_split {
            ForEach($prefs.workflow) { $stage in
                if let index = prefs.workflow.firstIndex(where: { $0.id == stage.id }) {
                    stageRow(index, stage: $stage)
                }
            }
        }
    }

    private func stageRow(_ index: Int, stage: Binding<WorkflowStage>) -> some View {
        VStack(alignment: .leading) {
            HStack {
                Text("\(index + 1)").monospacedDigit()
                StageMember(stage: stage, members: candidates, prefs: prefs)
                if index > 0 {
                    NodeDependencies(count: index, stage: stage)
                }
                StageAccess(stage: stage)
                Button { move(index, index - 1) } label: { Image(systemName: "arrow.up") }.disabled(index == 0 || prefs.workflow.contains { $0.depends_on != nil }).help("自定义依赖时请先清除依赖，再调整顺序")
                Button { move(index, index + 1) } label: { Image(systemName: "arrow.down") }.disabled(index + 1 == prefs.workflow.count || prefs.workflow.contains { $0.depends_on != nil }).help("下移")
                Button { removeStage(index) } label: { Image(systemName: "minus.circle") }.help("移除步骤")
            }
            if store.spaces.count > 1 || stage.workspace_id.wrappedValue != nil {
                Picker("任务仓库", selection: stage.workspace_id) {
                    Text("本轮工作目录").tag(Optional<Int>.none)
                    ForEach(store.spaces) { Text($0.root).tag(Optional($0.id)) }
                }
            }
            StageOptions(stage: stage, prefs: prefs)
            TextField("交给这位助手的任务", text: stage.task, axis: .vertical).lineLimit(2...5)
        }.padding(10).background(Color.rail, in: RoundedRectangle(cornerRadius: 10))
    }

    private func move(_ from: Int, _ to: Int) {
        let joins = prefs.workflow.map(\.parallel)
        prefs.workflow.swapAt(from, to)
        for index in prefs.workflow.indices { prefs.workflow[index].parallel = joins[index] }
    }

    private func removeStage(_ index: Int) {
        let first = prefs.workflow[index].parallel != true
        prefs.workflow.remove(at: index)
        for i in prefs.workflow.indices {
            let old = prefs.workflow[i].depends_on
            prefs.workflow[i].depends_on = old?.filter { $0 != index+1 }.map { $0 > index+1 ? $0 - 1 : $0 }
        }
        if first && index < prefs.workflow.count { prefs.workflow[index].parallel = false }
    }

    private func load() async {
        defer { busy = false }
        do {
            let catalog: ModelChoices = try await store.api.read("models")
            choices = catalog.models
            issue = catalog.warning
            if let id {
                let path = "agents/\(id)"
                let detail: Agent = try await store.api.read(path)
                tools = try await store.api.read(path + "/tools")
                let bindings: Servers = try await store.api.read(path + "/mcp/servers")
                servers = bindings.servers
                name = detail.name
                instructions = detail.instructions ?? ""
                memory = detail.memory ?? ""
                prefs = detail.preferences ?? AssistantPreferences()
                model = detail.model
                revision = detail.revision
            } else {
                model = preset ?? choices.first { $0.id == store.selected?.model }?.id ?? choices.first?.id ?? ""
                if let preset {
                    name = preset == "cli/grok" ? "Grok" : "WorkBuddy"
                    prefs.history_mode = "dialogue"
                    prefs.skill_mode = "off"
                    prefs.teammates = []
                }
            }
            await store.refreshSkills()
        } catch { issue = error.localizedDescription }
    }

    private func save() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let saved = try await store.saveAgent(id: id, revision: revision, name: name, model: model,
                                                  instructions: instructions, memory: memory, preferences: prefs, tools: tools)
            if id == nil { store.select(nil, agent: saved.id, project: store.project) }
            dismiss()
        } catch { issue = error.localizedDescription }
    }
}

func effortName(_ value: String) -> String {
    ["on": "开启", "off": "关闭", "low": "低", "medium": "中", "high": "高", "max": "最高"][value] ?? "默认"
}

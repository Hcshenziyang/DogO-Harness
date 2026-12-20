import SwiftUI

/// 共用助手编辑器的草稿，切换标签无需写入后端。
struct AssistantTeamSettings: View {
    @EnvironmentObject private var store: Workspace
    @Binding var prefs: AssistantPreferences
    @Binding var tools: AssistantTools
    let choices: [ModelChoice]
    let others: [Agent]
    let candidates: [Agent]
    let openTemplates: () -> Void

    var body: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 8) {
                Toggle("允许作为核心助手调度协作", isOn: $tools.delegate_task)
                Text("会话中选中的助手负责分工、复核和统一回复。关闭委派后仍能独立使用技能。")
                    .font(.caption).foregroundStyle(Color.inkSecondary)
            }
        }
        if tools.delegate_task {
            SurfaceCard {
                VStack(alignment: .leading, spacing: 10) {
                    temporaryAccess
                }
            }
            if !others.isEmpty {
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 10) {
                        fixedMembers
                    }
                }
            }
            SurfaceCard {
                VStack(alignment: .leading, spacing: 10) {
                    workflowSettings
                }
            }
        }
    }

    @ViewBuilder private var temporaryAccess: some View {
        Toggle("允许按需创建临时助手", isOn: $prefs.allow_temporary)
            .disabled(prefs.workflow.contains { $0.temporary != nil })
        if prefs.allow_temporary {
            Text("普通对话按需分工。临时角色只在本轮使用，默认跟随本轮模型，不继承私有记忆，不能再次委派。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
            DisclosureGroup("允许临时助手另选的模型 · \(prefs.temporary_models.count)") {
                VStack(alignment: .leading, spacing: 8) {
                    Text("选中后，任务内容可能交给对应的模型服务。").font(.caption)
                    ForEach(choices.filter { !$0.id.hasPrefix("cli/") }) { option in
                        Toggle(option.label, isOn: Binding(get: { prefs.temporary_models.contains(option.id) }, set: {
                            if $0 { prefs.temporary_models.insert(option.id) } else { prefs.temporary_models.remove(option.id) }
                        }))
                    }
                    ForEach(prefs.temporary_models.subtracting(choices.map(\.id)).sorted(), id: \.self) { missing in
                        Button("移除不可用的模型 · " + missing) { prefs.temporary_models.remove(missing) }
                    }
                }.padding(.top, 8).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        Text("协作读写使用独立副本。子任务的命令和 MCP 默认关闭，须由主助手和子助手共同授权。")
            .font(.caption).foregroundStyle(Color.inkSecondary)
    }

    @ViewBuilder private var fixedMembers: some View {
        Toggle("手动指定固定助手", isOn: Binding(get: { prefs.teammates != nil }, set: {
            prefs.teammates = $0 ? Set(candidates.map(\.id)) : nil
        }))
        Text("默认允许其他非命令行助手参与。委派给本机 CLI 需要在这里手动勾选，任务文本可能发送给外部服务。")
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

    @ViewBuilder private var workflowSettings: some View {
        Picker("拆分方式", selection: $prefs.auto_split) {
            Text("手动编排").tag(false)
            Text("主助手自动拆分").tag(true)
        }.pickerStyle(.segmented)

        if !prefs.auto_split {
            HStack {
                Text("协作流程").font(.headline)
                Spacer()
                Button("流程模板", action: openTemplates)
                    .buttonStyle(SoftPillStyle())
                Menu("添加步骤") {
                    if prefs.allow_temporary {
                        Button("临时助手") { prefs.workflow.append(WorkflowStage(agent_id: nil, task: "", read_only: true, temporary: TemporaryRole())) }
                    }
                    ForEach(candidates) { member in
                        Button(member.name) { prefs.workflow.append(WorkflowStage(agent_id: member.id, task: "", read_only: true)) }
                    }
                }.fixedSize().disabled((candidates.isEmpty && !prefs.allow_temporary) || prefs.workflow.count >= 8)
            }
            Text("可按顺序、并行组或指定依赖执行。指定依赖时，仅等待选中的任务，留空表示独立执行。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        } else {
            Text("发送时打开协作流程，核心助手根据目标、技能和授权成员安排最多 8 步。直接引用流程型技能可按指定步骤执行。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        }

        numberPicker("委派层级", $prefs.max_depth, [1, 2], "层", "仅直接委派")
        Text("二级顾问限只读。主助手和发起咨询的助手都要开启第二层。").font(.caption).foregroundStyle(Color.inkSecondary)
        Toggle("每项使用临时 Git 工作树和独立分支", isOn: $prefs.git_worktrees)
        Text("从当前目录快照建临时仓库，每项独立提交，合并后清理。原仓库的分支和索引保持不变。").font(.caption).foregroundStyle(Color.inkSecondary)
        Toggle("审查通过后仅预览，不自动写回", isOn: $prefs.preview_only)
        if prefs.preview_only && !ClientFeatures.isVisible(.changeReview) {
            Text("候选文件会保留。启用变更审阅插件后可手动选择写回。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        }
        Picker("合并冲突处理", selection: $prefs.resolver) {
            Text("保留候选，等待人工处理").tag(Optional<Int>.none)
            ForEach(candidates) { Text($0.name + " 解决后重新验证").tag(Optional($0.id)) }
        }
        #if DOGO_PLUGIN_DELIVERY
        if ClientFeatures.isVisible(.delivery) {
            VerificationCommand(prefs: $prefs)
        }
        #endif
        Toggle("随流程附上最近对话正文", isOn: $prefs.share_dialogue)
            .disabled(prefs.history_mode == "current")
        if prefs.share_dialogue && prefs.history_mode != "current" {
            Text("向所有流程参与者的模型提供最近最多 3 轮可见问答，合计最多 8 KiB。工具记录和私有记忆不随附。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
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
        SurfaceCard(padding: 10, radius: 10, background: Color.surfaceMuted) {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("\(index + 1)").monospacedDigit().fontWeight(.semibold)
                    StageMember(stage: stage, members: candidates, prefs: prefs)
                    if index > 0 {
                        NodeDependencies(count: index, stage: stage)
                    }
                    StageAccess(stage: stage)
                    Spacer()
                    Button { move(index, index - 1) } label: { Image(systemName: "arrow.up") }
                        .disabled(index == 0 || prefs.workflow.contains { $0.depends_on != nil })
                        .help("自定义依赖时请先清除依赖，再调整顺序")
                    Button { move(index, index + 1) } label: { Image(systemName: "arrow.down") }
                        .disabled(index + 1 == prefs.workflow.count || prefs.workflow.contains { $0.depends_on != nil })
                        .help("下移")
                    Button { removeStage(index) } label: { Image(systemName: "minus.circle") }
                        .help("移除步骤")
                }
                if store.spaces.count > 1 || stage.workspace_id.wrappedValue != nil {
                    Picker("任务仓库", selection: stage.workspace_id) {
                        Text("本轮工作目录").tag(Optional<Int>.none)
                        ForEach(store.spaces) { Text($0.root).tag(Optional($0.id)) }
                    }
                }
                StageOptions(stage: stage, prefs: prefs)
                TextField("交给这位助手的任务", text: stage.task, axis: .vertical).lineLimit(2...5)
            }
        }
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
            prefs.workflow[i].depends_on = old?.filter { $0 != index + 1 }.map { $0 > index + 1 ? $0 - 1 : $0 }
        }
        if first && index < prefs.workflow.count { prefs.workflow[index].parallel = false }
    }
}

extension AssistantTeamSettings {
    static func invalid(_ prefs: AssistantPreferences, _ candidates: [Agent]) -> Bool {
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
}

import SwiftUI

/// The editor and the live graph both use the same role / permission controls.
struct StageMember: View {
    @Binding var stage: WorkflowStage
    let members: [Agent]
    let prefs: AssistantPreferences
    var body: some View {
        Picker("参与者", selection: Binding<Int?>(get: {stage.agent_id}, set: { value in
            stage.agent_id = value
            stage.temporary = value == nil ? TemporaryRole() : nil
        })) {
            if prefs.allow_temporary || stage.temporary != nil {
                Text("临时助手").tag(Optional<Int>.none)
            }
            ForEach(members) { Text($0.name).tag(Optional($0.id)) }
        }.labelsHidden()
    }
}

struct StageOptions: View {
    @EnvironmentObject private var store: Workspace
    @Binding var stage: WorkflowStage
    let prefs: AssistantPreferences
    private var choices: [SkillInfo] {
        store.skills.filter {
            $0.kind != "workflow" && $0.issue == nil && prefs.skill_mode != "off" &&
            (($0.global == false && prefs.skill_mode == "auto") || prefs.skills.contains($0.name))
        }
    }

    var body: some View {
        if let value = Binding($stage.temporary) {
            roleFields(value)
        }
        if !stage.read_only {
            Toggle("交付文件检查", isOn: Binding(get: { stage.check != nil }, set: { stage.check = $0 ? OutputCheck() : nil }))
                .font(.callout)
            if let check = Binding($stage.check) {
                checkFields(check)
            }
        }
    }

    @ViewBuilder private func roleFields(_ value: Binding<TemporaryRole>) -> some View {
        TextField("临时角色与职责，例如检查时间线并给出反例", text: value.role)
        HStack {
            Picker("模型", selection: value.model) {
                Text("跟随本轮").tag("")
                ForEach(prefs.temporary_models.sorted(), id: \.self) { Text($0).tag($0) }
            }
            Menu {
                ForEach(choices) { skill in
                    Toggle(skill.name, isOn: Binding(get: { value.wrappedValue.skills.contains(skill.name) }, set: { chosen in
                        if chosen { value.wrappedValue.skills.insert(skill.name) }
                        else { value.wrappedValue.skills.remove(skill.name) }
                    }))
                }
                if choices.isEmpty { Text("请先在技能页绑定项目或全局技能") }
                if !value.wrappedValue.skills.isEmpty {
                    Divider()
                    Button("清空技能") { value.wrappedValue.skills = [] }
                }
            } label: {
                Label("技能 \(value.wrappedValue.skills.count)", systemImage: "sparkles")
            }.fixedSize()
        }.controlSize(.small)
        HStack {
            Stepper(value:value.step_limit, in:0...256) {
                Text(value.wrappedValue.step_limit == 0 ? "共享步数" : "最多 \(value.wrappedValue.step_limit) 步")
            }.fixedSize().help("计入本轮总预算。设定上限后，最后一步只用于交接或提交审查结果。")
            Toggle("可提问", isOn:value.ask_user).help("允许此步骤暂停等待用户回答。工具审批独立进行。")
            if stage.read_only {
                Picker("材料", selection: Binding(get: {
                    value.wrappedValue.context_only ? "context" : value.wrappedValue.independent_review ? "review" : "all"
                }, set: { source in
                    value.wrappedValue.context_only = source == "context"
                    value.wrappedValue.independent_review = source == "review"
                })) {
                    Text("文件和交接").tag("all")
                    Text("仅看交接材料").tag("context")
                    Text("独立审查文件").tag("review")
                }.help("独立审查需依赖有交付检查的步骤。保留原始要求和本人的上轮审查意见，隐藏其他助手的交接。")
            } else {
                Toggle("申请命令", isOn: value.commands)
                Toggle("申请 MCP", isOn: value.mcp)
            }
        }.controlSize(.small)
        if !value.wrappedValue.skills.isEmpty {
            Text(value.wrappedValue.skills.sorted().joined(separator:" · ")).font(.caption).foregroundStyle(.secondary)
        }
    }

    @ViewBuilder private func checkFields(_ check: Binding<OutputCheck>) -> some View {
        HStack {
            TextField("文件相对路径",text:check.path)
            Toggle("首行标题不计字数",isOn:check.heading)
        }
        HStack {
            Text("正文汉字")
            TextField("最少",value:check.min_han,format:.number.grouping(.never)).frame(width:72)
            Text("至")
            TextField("最多",value:check.max_han,format:.number.grouping(.never)).frame(width:72)
            Text("0 为不限")
            Spacer()
            Stepper("检查返工 \(check.wrappedValue.max_revisions) 次",value:check.max_revisions,in:0...2)
        }.font(.callout).controlSize(.small)
        HStack {
            Text("本步交稿至少")
            TextField("汉字",value:check.draft_min_han,format:.number.grouping(.never)).frame(width:72)
            Text("字，可给后续删改留余量。0 则沿用终稿要求。").foregroundStyle(.secondary)
        }.font(.callout).controlSize(.small)
        if let role = stage.temporary, !role.commands && !role.mcp && !role.ask_user {
            Stepper("审查要求修改后，最多返工并复审 \(check.wrappedValue.review_revisions) 次",value:check.review_revisions,in:0...2)
                .font(.callout).controlSize(.small)
                .help("只用于单文件编辑及后续只读临时审查。拒绝、用户停止或执行失败不会自动重试。")
        } else if check.wrappedValue.review_revisions > 0 {
            Text("此步骤不能在审查后自动返工。").foregroundStyle(Color.clay)
            Button("关闭审查返工") { check.wrappedValue.review_revisions = 0 }
        }
    }
}

struct StageAccess: View {
    @Binding var stage: WorkflowStage
    var body: some View {
        Toggle("只读", isOn: Binding(get:{ stage.read_only },set:{ enabled in
            stage.read_only = enabled
            if enabled {
                stage.check = nil
                stage.temporary?.commands = false
                stage.temporary?.mcp = false
            } else {
                stage.temporary?.context_only = false
                stage.temporary?.independent_review = false
            }
        }))
    }
}

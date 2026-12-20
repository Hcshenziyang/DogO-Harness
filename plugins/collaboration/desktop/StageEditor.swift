import SwiftUI

/// The editor and the live graph both use the same role / permission controls.
struct StageMember: View {
    @Binding var stage: WorkflowStage
    let members: [Agent]
    let prefs: AssistantPreferences
    var body: some View {
        Picker("参与者", selection: Binding<Int?>(get: {stage.agent_id}, set: { value in
            stage.context_only = nil
            stage.agent_id = value
            stage.temporary = value == nil ? TemporaryRole() : nil
        })) {
            if prefs.allow_temporary || stage.temporary != nil {
                Text("临时助手").tag(Optional<Int>.none)
            }
            ForEach(members) { Text($0.name).tag(Optional($0.id)) }
        }.labelsHidden()
            .disabled(!ClientFeatures.isVisible(.delivery) && stage.temporary?.independent_review == true)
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
        } else if stage.read_only {
            Toggle("仅使用会话和交接材料", isOn: Binding(get: { stage.context_only == true },
                set: { stage.context_only = $0 ? true : nil }))
                .help("不创建工作目录副本，不提供文件、命令或 MCP 工具")
                .font(.callout)
        }
        #if DOGO_PLUGIN_DELIVERY
        if ClientFeatures.isVisible(.delivery) {
            DeliveryChecks(stage: $stage)
        }
        #endif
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
                    if ClientFeatures.isVisible(.delivery) || value.wrappedValue.independent_review {
                        Text("独立审查文件").tag("review")
                    }
                }.disabled(!ClientFeatures.isVisible(.delivery) && value.wrappedValue.independent_review)
                .help("独立审查只读，需依赖带交付检查的步骤。审查助手看不到上游结论，读完全部待审文件后才能提交裁决。")
            } else {
                Toggle("申请命令", isOn: value.commands)
                Toggle("申请 MCP", isOn: value.mcp)
            }
        }.controlSize(.small)
        if !value.wrappedValue.skills.isEmpty {
            Text(value.wrappedValue.skills.sorted().joined(separator:" · ")).font(.caption).foregroundStyle(.secondary)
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
                stage.context_only = nil
                stage.temporary?.context_only = false
                stage.temporary?.independent_review = false
            }
        }))
        .disabled(!ClientFeatures.isVisible(.delivery) && (stage.check != nil || stage.temporary?.independent_review == true))
    }
}

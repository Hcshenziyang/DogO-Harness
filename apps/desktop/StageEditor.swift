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
        TextField("交付文件的相对路径", text:check.path)
        ForEach(check.validators.indices, id:\.self) { index in
            HStack(alignment:.top, spacing:10) {
                RuleEditor(rule:check.validators[index])
                Button("删除检查",systemImage:"minus.circle") {
                    check.wrappedValue.validators.remove(at:index)
                }.labelStyle(.iconOnly).buttonStyle(.borderless)
                    .disabled(check.wrappedValue.validators.count == 1)
            }.padding(10).background(Color.mist.opacity(0.42), in:RoundedRectangle(cornerRadius:8))
        }
        HStack {
            Menu("添加检查") {
                ForEach(DeliveryRule.Kind.allCases, id:\.self) { kind in
                    Button(kind.label) { check.wrappedValue.validators.append(DeliveryRule(kind:kind)) }
                }
            }.fixedSize().disabled(check.wrappedValue.validators.count >= 8)
            Spacer()
            Stepper("检查返工 \(check.wrappedValue.max_revisions) 次",value:check.max_revisions,in:0...2)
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
                stage.context_only = nil
                stage.temporary?.context_only = false
                stage.temporary?.independent_review = false
            }
        }))
    }
}

private struct RuleEditor: View {
    @Binding var rule: DeliveryRule

    var body: some View {
        VStack(alignment:.leading, spacing:8) {
            Picker("规则", selection:$rule.kind) {
                ForEach(DeliveryRule.Kind.allCases,id:\.self) { Text($0.label).tag($0) }
            }.labelsHidden().fixedSize()
            switch rule.kind {
            case .text_length:
                HStack {
                    Picker("单位", selection:$rule.unit) {
                        Text("字符").tag("characters")
                        Text("字节").tag("bytes")
                        Text("行").tag("lines")
                        Text("空白分隔词").tag("words")
                    }.labelsHidden().fixedSize()
                    Toggle("跳过首行",isOn:$rule.skip_first_line)
                }
                HStack {
                    number("最少",$rule.min)
                    number("最多",$rule.max)
                    number("交接下限",$rule.handoff_min)
                }
                if rule.unit == "characters" {
                    TextField("可选 · 匹配单个字符的正则表达式",text:$rule.filter)
                }
                hint("0 表示不限。交接下限只在本步生效，合并后复核最终范围。")
            case .pattern:
                TextField("内容须匹配的正则表达式",text:$rule.pattern)
            case .json_object:
                TextField("必需的字段名，每行一个", text: Binding(
                    get: {rule.keys.joined(separator:"\n")},
                    set: {rule.keys = $0.isEmpty ? [] : $0.components(separatedBy:"\n")}
                ),axis:.vertical).lineLimit(2...5)
            case .command:
                hint("要求核心助手已配置验证命令。合并候选后按目录运行一次，沿用核心助手的权限和命令审批。")
            case .markdown_heading: hint("首行为 # 和空格开头的标题，下一行起须有内容。")
            case .file_exists: hint("检查能否读取此文本文件，允许空文件。")
            case .file_changed: hint("本步须创建文件或改变内容，合并后也必须与原文件不同。")
            case .non_empty: hint("文本须包含非空白内容。")
            }
        }.font(.callout).controlSize(.small).frame(maxWidth:.infinity,alignment:.leading)
    }

    private func number(_ label: String, _ value: Binding<Int>) -> some View {
        HStack(spacing:4) {
            Text(label)
            TextField(label,value:value,format:.number.grouping(.never)).frame(width:60)
        }
    }
    private func hint(_ text: String) -> some View {
        Text(text).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
    }
}

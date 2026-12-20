import SwiftUI

#if DOGO_PLUGIN_COLLABORATION
struct DeliveryChecks: View {
    @Binding var stage: WorkflowStage
    var body: some View {
            if !stage.read_only {
                Toggle("交付文件检查", isOn: Binding(get: { stage.check != nil }, set: { stage.check = $0 ? OutputCheck() : nil }))
                    .font(.callout)
                if let check = Binding($stage.check) {
                    checkFields(check)
                }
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

struct VerificationCommand: View {
    @Binding var prefs: AssistantPreferences
    var body: some View {
        TextField("写回前验证命令，如 cargo test --locked", text: $prefs.verification)
        Text("变更先在隔离副本验证，命令须获得授权且成功退出。留空只做模型审查。审查须明确通过才能写回。").font(.caption).foregroundStyle(Color.inkSecondary)
    }
}
#endif

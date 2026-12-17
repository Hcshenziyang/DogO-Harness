import SwiftUI

/// 聊天栏只改变下一次发送。持久化配置在这里明确选定助手，不改变正在聊天的接收者。
struct SettingsCenter: View {
    private enum Page: String, CaseIterable {
        case agents = "助手与技能", models = "全局模型", memory = "记忆文档", mcp = "MCP 服务", cli = "命令行助手"
        var icon: String {
            switch self {
            case .agents: "person.2"
            case .models: "square.stack.3d.up"
            case .memory: "books.vertical"
            case .mcp: "puzzlepiece.extension"
            case .cli: "terminal"
            }
        }
    }
    private struct Editor: Identifiable {
        let id = UUID()
        let agent: Int?
        let tab: AssistantTab
        var preset: String?
    }
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var page = Page.agents
    @LocalState private var selected: Int?
    @LocalState private var editor: Editor?
    private var agentID: Int { selected ?? store.receiver?.id ?? store.agent }
    private var current: Agent? { store.agents.first { $0.id == agentID } }

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 5) {
                HStack { Mark(); Text("设置").font(.title2.bold()) }.padding(.horizontal, 10).padding(.vertical, 18)
                ForEach(Page.allCases, id: \.self) { item in
                    Button { page = item } label: {
                        HStack(spacing: 10) {
                            Image(systemName: item.icon).frame(width: 20)
                            Text(item.rawValue).fontWeight(page == item ? .semibold : .regular)
                        }.foregroundStyle(page == item ? Color.clay : Color.ink)
                    }.buttonStyle(RailButton(selected: page == item))
                }
                Spacer()
                Divider()
                Button("完成", systemImage: "checkmark") { dismiss() }.buttonStyle(RailButton()).keyboardShortcut(.cancelAction)
            }.padding(14).frame(width: 186).background(Color.rail)
            Divider()
            VStack(alignment: .leading, spacing: 18) {
                HStack {
                    Text(page.rawValue).font(.title2.bold())
                    Spacer()
                    if [.agents,.memory,.mcp].contains(page), current != nil {
                        Picker("助手",selection: Binding(get: {agentID},set: {selected=$0})) {
                            ForEach(store.agents) { Text($0.name).tag($0.id) }
                        }.frame(maxWidth: 260)
                    }
                }
                Divider()
                switch page {
                case .agents: agents
                case .models: SettingsPanel(item: .models)
                case .mcp: SettingsPanel(item: .mcp, target:agentID).id(agentID)
                case .memory: DocumentShelf(agent: agentID).id(agentID)
                case .cli: cli
                }
                Spacer(minLength: 0)
            }.padding(24).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(width: min(906,(NSScreen.main?.visibleFrame.width ?? 1024)-70),height:min(654,(NSScreen.main?.visibleFrame.height ?? 748)-84))
        .background(Color.paper).foregroundStyle(Color.ink)
        .sheet(item: $editor) { request in
            AssistantEditor(id: request.agent, preset: request.preset, tab: request.tab)
        }
    }

    private var agents: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 14) {
                Image(systemName: "person.crop.circle").font(.system(size: 32)).foregroundStyle(Color.clay)
                VStack(alignment: .leading, spacing: 4) {
                    Text(current?.name ?? "未选择助手").font(.headline)
                    Text(current?.modelLabel(in: store.models) ?? "请先连接本地服务").font(.callout).foregroundStyle(.secondary).lineLimit(1)
                }
                Spacer()
                Button("新建助手", systemImage: "plus") { editor = Editor(agent: nil,tab:.profile) }
            }
            Text("以下设置随助手保存，跨会话生效。聊天栏里的模型和回复模式只影响本轮。")
                .font(.callout).foregroundStyle(.secondary)
            ScrollView {
                VStack(spacing: 0) {
                    row(.profile,"person.text.rectangle","身份与指令","助手名称、职责、系统提示词和私有记忆")
                    row(.model,"slider.horizontal.3","模型与上下文","默认模型、思考强度、历史范围和任务预算")
                    row(.skills,"sparkles","技能管理","安装全局或项目技能，选择自动发现或固定载入")
                    row(.tools,"lock.shield","工具权限","文件、命令、记忆写入和助手执行设置")
                    row(.team,"person.2","协作流程","核心助手、固定成员、临时角色和交付检查")
                }.background(.white,in:RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.mist))
            }
        }.disabled(!store.online)
    }
    private func row(_ tab: AssistantTab, _ icon:String, _ title:String, _ detail:String) -> some View {
        VStack(spacing: 0) {
            if tab != .profile { Divider().padding(.leading,54) }
            Button { editor = Editor(agent:agentID,tab:tab) } label: {
                HStack(spacing:14) {
                    Image(systemName:icon).frame(width:24).foregroundStyle(Color.clay)
                    VStack(alignment:.leading,spacing:4) {
                        Text(title).fontWeight(.medium)
                        Text(detail).font(.callout).foregroundStyle(.secondary).lineLimit(2)
                    }
                    Spacer()
                    Image(systemName:"chevron.right").font(.caption).foregroundStyle(.secondary)
                }.padding(15).contentShape(Rectangle())
            }.buttonStyle(.plain).disabled(current == nil)
        }
    }

    private var cli: some View {
        ScrollView {
            VStack(alignment: .leading,spacing:16) {
                Text("本机应用负责启动命令，模型仍可能联网并消耗对应账号额度。连接状态只表示程序路径已配置。")
                    .foregroundStyle(.secondary)
                cliRow("WorkBuddy", model:"cli/workbuddy", key:"DOGO_WORKBUDDY_CLI", command:"codebuddy")
                cliRow("Grok", model:"cli/grok", key:"DOGO_GROK_CLI", command:"grok login")
                Text("使用方法").font(.headline)
                Text("在终端完成登录后，从聊天框右下角选择对应助手。每次发送都启动独立进程，传入助手指令及所选历史正文，不传 DogO 工具。")
                Text("路径变化时，在数据目录的 .env 文件中填写上面的变量和程序绝对路径，重新启动 DogO。").foregroundStyle(.secondary)
                Button("打开数据目录") { NSWorkspace.shared.open(store.service.root) }
            }.frame(maxWidth:.infinity,alignment:.leading).padding(2)
        }
    }
    private func cliRow(_ title:String, model:String, key:String, command:String) -> some View {
        let path = (try? store.service.configuration())?[key] ?? ""
        let enabled = store.models.contains { $0.id == model }
        let assistants = store.agents.filter { $0.usesCLI(model) }
        let hasModels = store.models.contains { $0.id.hasPrefix(model + "/") }
        let selectable = hasModels || assistants.contains { $0.model != model }
        return VStack(alignment:.leading,spacing:8) {
            HStack {
                Text(title).font(.headline)
                Spacer()
                Text(enabled ? "路径已配置" : "待配置").foregroundStyle(enabled ? Color.green : Color.secondary)
            }
            Text(verbatim:key + "=" + path).font(.caption.monospaced()).textSelection(.enabled)
            let quoted = "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
            let login = path.isEmpty ? command : quoted + (model == "cli/grok" ? " login" : "")
            HStack {
                Text("终端登录").foregroundStyle(.secondary)
                Text(verbatim:login).font(.caption.monospaced()).textSelection(.enabled).lineLimit(2)
                CopyButton(text:login)
            }
            if enabled && hasModels {
                Text("模型列表来自本机 CLI。可为每个助手指定模型，也可跟随 CLI 默认设置。调用报错时可在这里更换模型。")
                    .font(.callout).foregroundStyle(.secondary)
            } else if enabled && model == "cli/workbuddy" {
                Text("本机 CodeBuddy CLI 未列出模型，可使用 CLI 默认设置。")
                    .font(.callout).foregroundStyle(.secondary)
            }
            ForEach(assistants.prefix(selectable ? assistants.count : 1)) { agent in
                HStack {
                    Button("用「\(agent.name)」新建会话") { store.select(nil,agent:agent.id); dismiss() }.disabled(!enabled)
                    if selectable {
                        Text(agent.modelLabel(in: store.models)).foregroundStyle(.secondary).lineLimit(1)
                        Spacer()
                        Button("选择模型") { editor = Editor(agent:agent.id, tab:.model) }.disabled(!enabled)
                    }
                }
            }
            if enabled && (selectable || assistants.isEmpty) {
                Button("创建独立助手") { editor=Editor(agent:nil, tab:.profile, preset:model) }
            }
        }.padding(16).background(.white,in: RoundedRectangle(cornerRadius:12))
    }
}

import SwiftUI

/// 统一单层设置中心。助手设置、全局模型与用量、MCP 与记忆文档均在原视图内平滑切换，消除多层弹窗叠加。
struct SettingsCenter: View {
    private enum Page: String, CaseIterable {
        case agents = "助手与技能"
        case models = "全局模型"
        case memory = "记忆文档"
        case mcp = "MCP 服务"
        case cli = "命令行助手"
        case permissions = "权限与安全"
        case data = "本地数据"

        var icon: String {
            switch self {
            case .agents: "person.2"
            case .models: "square.stack.3d.up"
            case .memory: "books.vertical"
            case .mcp: "puzzlepiece.extension"
            case .cli: "terminal"
            case .permissions: "lock.shield"
            case .data: "externaldrive"
            }
        }
    }

    var openPermissions = false
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var page = Page.agents
    @LocalState private var assistantTab = AssistantTab.profile
    @LocalState private var selected: Int?
    @LocalState private var creating = false
    @LocalState private var presetModel: String?
    @LocalState private var edited = false
    @LocalState private var discard: DiscardRequest?
    @LocalState private var deletingAgent: Agent?
    @LocalState private var changingAgent = false
    @LocalState private var agentIssue: String?

    private var visiblePages: [Page] {
        Page.allCases.filter { $0 != .memory || ClientFeatures.isVisible(.memory) }
    }
    private var agentID: Int { selected ?? store.receiver?.id ?? store.agent }
    private var current: Agent? { store.agents.first { $0.id == agentID } }

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Mark(size: 22)
                    Text("设置").font(.title2.bold())
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 16)

                ForEach(visiblePages, id: \.self) { item in
                    Button {
                        guard page != item else { return }
                        $discard.check(edited) {
                            creating = false
                            presetModel = nil
                            page = item
                        }
                    } label: {
                        HStack(spacing: 10) {
                            Image(systemName: item.icon).frame(width: 20)
                            Text(item.rawValue).fontWeight(page == item ? .semibold : .regular)
                        }
                        .foregroundStyle(page == item ? Color.clay : Color.ink)
                    }
                    .buttonStyle(RailButton(selected: page == item, accent: true))
                }

                Spacer()
                Divider().overlay(Color.hairline).padding(.vertical, 4)
                Button("完成", systemImage: "checkmark") { $discard.check(edited) { dismiss() } }
                    .buttonStyle(RailButton())
                    .keyboardShortcut(.cancelAction)
            }
            .padding(14)
            .frame(width: 196)
            .background(Color.rail)

            Divider().overlay(Color.hairline)

            VStack(alignment: .leading, spacing: 14) {
                header
                if let agentIssue, page == .agents {
                    Text(agentIssue).font(.callout).foregroundStyle(.red)
                }
                Divider().overlay(Color.hairline)
                content
            }
            .padding(22)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(
            width: min(960, (NSScreen.main?.visibleFrame.width ?? 1080) - 60),
            height: min(680, (NSScreen.main?.visibleFrame.height ?? 760) - 70)
        )
        .background(Color.paper)
        .foregroundStyle(Color.ink)
        .onPreferenceChange(EditedForm.self) { edited = $0 }
        .interactiveDismissDisabled(edited || store.managingData)
        .confirmDiscard($discard)
        .disabled(changingAgent || store.managingData)
        .onAppear { if openPermissions { page = .permissions } }
        .alert("删除助手？", isPresented: Binding(
            get: { deletingAgent != nil }, set: { if !$0 { deletingAgent = nil } }
        ), presenting: deletingAgent) { target in
            Button("取消", role: .cancel) {}
            Button("删除", role: .destructive) {
                changeAgent {
                    try await store.deleteAgent(target.id)
                    selected = store.defaultAgent
                }
            }
        } message: { target in
            let replacement = target.id == store.defaultAgent
                ? store.agents.first { $0.id != target.id }?.name
                : store.agentName(store.defaultAgent)
            Text("删除「\(target.name)」后，历史消息和署名会保留，原会话将由「\(replacement ?? "默认助手")」接续。此操作无法撤销。")
        }
        .onChange(of: selected) { _, _ in agentIssue = nil }
        .onAppear {
            if selected == nil { selected = store.receiver?.id ?? store.agent }
            if !visiblePages.contains(page) { page = .agents }
        }
        .onChange(of: visiblePages) { _, pages in
            if !pages.contains(page) { page = .agents }
        }
    }

    private func changeAgent(_ action: @escaping @MainActor () async throws -> Void) {
        changingAgent = true
        agentIssue = nil
        Task { @MainActor in
            defer { changingAgent = false }
            do { try await action() }
            catch { agentIssue = error.localizedDescription }
        }
    }

    private var header: some View {
        HStack(spacing: 12) {
            Text(creating ? "新建助手" : page.rawValue)
                .font(.title2.bold())
            if edited { StatusPill(text: "未保存", tint: .clay) }

            Spacer()

            if ([.agents, .mcp].contains(page) || (page == .memory && ClientFeatures.isVisible(.memory))), !creating, current != nil {
                Picker("助手", selection: Binding(get: { agentID }, set: { id in
                    guard id != agentID else { return }
                    $discard.check(edited) { selected = id }
                })) {
                    ForEach(store.agents) { agent in
                        Text(agent.name + (agent.id == store.defaultAgent ? " · 默认" : "")).tag(agent.id)
                    }
                }
                .frame(maxWidth: 220)
            }

            if page == .agents && !creating {
                if let current {
                    Menu {
                        Button("设为全局默认助手", systemImage: "star") {
                            changeAgent { try await store.setDefaultAgent(current.id) }
                        }
                        .disabled(current.id == store.defaultAgent)
                        Button("复制助手配置", systemImage: "doc.on.doc") {
                            changeAgent {
                                let copy = try await store.copyAgent(current.id)
                                assistantTab = .profile
                                selected = copy.id
                            }
                        }
                        Divider()
                        Button("删除助手", systemImage: "trash", role: .destructive) {
                            deletingAgent = current
                        }
                        .disabled(store.agents.count <= 1 || store.sending)
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                    .disabled(!store.online || edited)
                    .help(edited ? "请先保存修改" : "助手管理 · 复制时不含私有记忆、工具授权或 MCP 服务")
                }
                Button {
                    $discard.check(edited) {
                        presetModel = nil
                        assistantTab = .profile
                        creating = true
                    }
                } label: {
                    Label("新建助手", systemImage: "plus")
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .disabled(!store.online)
            }
        }
    }

    @ViewBuilder private var content: some View {
        switch page {
        case .agents:
            if store.online || edited {
                AssistantConfigView(
                    id: creating ? nil : current?.id,
                    preset: presetModel,
                    tab: $assistantTab,
                    onSaved: { saved in
                        selected = saved.id
                        creating = false
                        presetModel = nil
                    },
                    onCancelCreate: creating ? {
                        creating = false
                        presetModel = nil
                    } : nil
                )
                .id(creating ? nil : current?.id)
            } else {
                ContentUnavailableView("本地服务未连接", systemImage: "bolt.slash")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        case .models:
            GlobalModelsView()
        case .mcp:
            MCPSettingsView(agent: agentID).id(agentID)
        case .memory:
            #if DOGO_PLUGIN_MEMORY
            if ClientFeatures.isVisible(.memory) {
                DocumentShelf(agent: agentID).id(agentID)
            }
            #else
            EmptyView()
            #endif
        case .cli:
            cli
        case .permissions:
            PermissionPanel(tools: {
                selected = store.receiver?.id ?? store.agent
                assistantTab = .tools
                page = .agents
            }, mcp: {
                selected = store.receiver?.id ?? store.agent
                page = .mcp
            })
        case .data:
            LocalDataSettings()
        }
    }

    private var cli: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("本机应用负责启动命令，模型仍可能联网并产生费用。连接状态只表示程序路径已配置。")
                    .font(.callout)
                    .foregroundStyle(Color.inkSecondary)

                cliRow("WorkBuddy", model: "cli/workbuddy", key: "DOGO_WORKBUDDY_CLI", command: "codebuddy")
                cliRow("Grok", model: "cli/grok", key: "DOGO_GROK_CLI", command: "grok login")

                SurfaceCard {
                    VStack(alignment: .leading, spacing: 8) {
                        SectionHeading(title: "使用方法")
                        Text("在终端完成登录后，从聊天框右下角选择对应助手。每次发送都启动独立进程，传入助手指令及所选历史正文，不传 DogO 工具。")
                            .font(.callout)
                        Text("路径变化时，在数据目录的 .env 文件中填写上面的变量和程序绝对路径，重新启动 DogO。")
                            .font(.caption)
                            .foregroundStyle(Color.inkSecondary)
                        Button("打开数据目录") { NSWorkspace.shared.open(store.service.root) }
                            .buttonStyle(SoftPillStyle())
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(2)
        }
    }

    private func cliRow(_ title: String, model: String, key: String, command: String) -> some View {
        let path = (try? store.service.configuration())?[key] ?? ""
        let enabled = store.models.contains { $0.id == model }
        let assistants = store.agents.filter { $0.usesCLI(model) }
        let hasModels = store.models.contains { $0.id.hasPrefix(model + "/") }
        let selectable = hasModels || assistants.contains { $0.model != model }
        return SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text(title).font(.headline)
                    Spacer()
                    StatusPill(text: enabled ? "路径已配置" : "待配置", tint: enabled ? .statusSuccess : .inkSecondary)
                }
                Text(verbatim: key + "=" + path)
                    .font(.caption.monospaced())
                    .foregroundStyle(Color.inkSecondary)
                    .textSelection(.enabled)
                let quoted = "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
                let login = path.isEmpty ? command : quoted + (model == "cli/grok" ? " login" : "")
                HStack(spacing: 8) {
                    Text("终端登录").font(.callout).foregroundStyle(Color.inkSecondary)
                    Text(verbatim: login).font(.caption.monospaced()).textSelection(.enabled).lineLimit(2)
                    CopyButton(text: login)
                }
                if enabled && hasModels {
                    Text("模型列表来自本机 CLI。可为每个助手指定模型，也可跟随 CLI 默认设置。调用报错时可在这里更换模型。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                } else if enabled && model == "cli/workbuddy" {
                    Text("本机 CodeBuddy CLI 未列出模型，可使用 CLI 默认设置。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
                ForEach(assistants.prefix(selectable ? assistants.count : 1)) { agent in
                    HStack {
                        Button("用「\(agent.name)」新建会话") {
                            store.select(nil, agent: agent.id)
                            dismiss()
                        }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(!enabled)
                        if selectable {
                            Text(agent.modelLabel(in: store.models))
                                .font(.caption)
                                .foregroundStyle(Color.inkSecondary)
                                .lineLimit(1)
                            Spacer()
                            Button("选择模型") {
                                selected = agent.id
                                assistantTab = .model
                                creating = false
                                page = .agents
                            }
                            .buttonStyle(SoftPillStyle())
                            .disabled(!enabled)
                        }
                    }
                }
                if enabled && (selectable || assistants.isEmpty) {
                    Button("创建独立助手") {
                        presetModel = model
                        assistantTab = .profile
                        creating = true
                        page = .agents
                    }
                    .buttonStyle(SoftPillStyle(tint: .clay))
                }
            }
        }
    }
}

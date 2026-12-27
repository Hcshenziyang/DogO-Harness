import SwiftUI

enum SettingsPage: String, CaseIterable {
    case agents = "助手与技能"
    case models = "全局模型"
    case mcp = "MCP 服务"
    case permissions = "权限与安全"
    case projects = "项目与目录"
    case automation = "自动触发"
    case data = "本地数据"

    var icon: String {
        switch self {
        case .agents: "person.2"
        case .models: "square.stack.3d.up"
        case .mcp: "puzzlepiece.extension"
        case .permissions: "lock.shield"
        case .projects: "folder"
        case .automation: "clock.arrow.circlepath"
        case .data: "externaldrive"
        }
    }
}

/// 统一单层设置中心。在同一面板内管理助手、模型、工具、权限、项目目录和本地数据。
struct SettingsCenter: View {
    var initialPage: SettingsPage = .agents
    var initialProjectID: Int? = nil
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var page: SettingsPage = .agents
    @LocalState private var assistantTab = AssistantTab.profile
    @LocalState private var selected: Int?
    @LocalState private var selectedProject: Int?
    @LocalState private var creating = false
    @LocalState private var creatingProject = false
    @LocalState private var presetModel: String?
    @LocalState private var edited = false
    @LocalState private var discard: DiscardRequest?
    @LocalState private var deletingAgent: Agent?
    @LocalState private var changingAgent = false
    @LocalState private var agentIssue: String?

    init(initialPage: SettingsPage = .agents, initialProjectID: Int? = nil, toolsFor agent: Int? = nil) {
        self.initialPage = initialPage
        self.initialProjectID = initialProjectID
        _page = State(initialValue: initialPage)
        _selectedProject = State(initialValue: initialProjectID)
        if let agent {
            _selected = State(initialValue: agent)
            _assistantTab = State(initialValue: .tools)
        }
    }

    private var visiblePages: [SettingsPage] {
        SettingsPage.allCases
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
            page = initialPage
            if selected == nil { selected = store.receiver?.id ?? store.agent }
            if selectedProject == nil {
                selectedProject = initialProjectID ?? store.project ?? store.projects.first?.id
            }
            if !visiblePages.contains(page) { page = .agents }
        }
        .onChange(of: initialPage) { _, value in page = value }
        .onChange(of: initialProjectID) { _, value in
            if let value { selectedProject = value }
        }
        .onChange(of: store.projects.map(\.id)) { _, ids in
            if selectedProject == nil || selectedProject.map({ !ids.contains($0) }) == true {
                selectedProject = initialProjectID.flatMap { ids.contains($0) ? $0 : nil } ?? ids.first
            }
        }
        .sheet(isPresented: $creatingProject) {
            NewProjectSheet(onCreated: { created in selectedProject = created.id })
                .environmentObject(store)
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

            if [.agents, .mcp].contains(page), !creating, current != nil {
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

            if page == .projects {
                if !store.projects.isEmpty {
                    Picker("项目", selection: Binding(
                        get: { selectedProject ?? store.project ?? store.projects.first?.id ?? 0 },
                        set: { selectedProject = $0 }
                    )) {
                        ForEach(store.projects) { project in
                            Text(project.name).tag(project.id)
                        }
                    }
                    .frame(maxWidth: 220)
                }
                Button { creatingProject = true } label: {
                    Label("新建项目", systemImage: "plus")
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .disabled(!store.online)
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
                            .frame(width: 24, height: 24)
                            .contentShape(Rectangle())
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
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
            GlobalModelsView(
                onNewSession: { agent in
                    store.select(nil, agent: agent.id)
                    dismiss()
                },
                onPresetModel: { model in
                    presetModel = model
                    assistantTab = .profile
                    creating = true
                    page = .agents
                },
                onSelectModel: { agent in
                    selected = agent.id
                    assistantTab = .model
                    creating = false
                    page = .agents
                }
            )
        case .mcp:
            MCPSettingsView(agent: agentID).id(agentID)
        case .permissions:
            PermissionPanel(tools: {
                selected = store.receiver?.id ?? store.agent
                assistantTab = .tools
                page = .agents
            }, mcp: {
                selected = store.receiver?.id ?? store.agent
                page = .mcp
            })
        case .projects:
            if let project = store.projects.first(where: { $0.id == selectedProject }) {
                ScrollView {
                    ProjectSettingsView(project: project)
                        .id(project.id)
                        .padding(2)
                        .padding(.bottom, 8)
                }
            } else {
                VStack(spacing: 12) {
                    Image(systemName: "folder")
                        .font(.system(size: 28))
                        .foregroundStyle(Color.inkSecondary)
                    Text("还没有项目")
                        .font(.headline)
                    Text("创建项目并关联工作目录后，可在这里统一管理名称和目录。")
                        .font(.callout)
                        .foregroundStyle(Color.inkSecondary)
                    Button("新建项目…") { creatingProject = true }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(!store.online)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        case .automation:
            AutomationPanel()
        case .data:
            LocalDataSettings()
        }
    }

}

import SwiftUI

enum SettingsPage: String, CaseIterable {
    case general = "通用与技能"
    case models = "全局模型"
    case mcp = "MCP 服务"
    case permissions = "权限与安全"
    case projects = "项目与目录"
    case automation = "自动触发"
    case proposals = "改进建议"
    case knowledgeSync = "经验同步"
    case data = "本地数据"

    var icon: String {
        switch self {
        case .general: "slider.horizontal.3"
        case .models: "square.stack.3d.up"
        case .mcp: "puzzlepiece.extension"
        case .permissions: "lock.shield"
        case .projects: "folder"
        case .automation: "clock.arrow.circlepath"
        case .proposals: "lightbulb"
        case .knowledgeSync: "arrow.triangle.2.circlepath"
        case .data: "externaldrive"
        }
    }
}

/// 统一单层设置中心。在同一面板内管理调度、模型、工具、权限、项目目录和本地数据。
struct SettingsCenter: View {
    var initialPage: SettingsPage = .general
    var initialProjectID: Int? = nil
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var page: SettingsPage = .general
    @LocalState private var generalTab = GeneralTab.profile
    @LocalState private var selectedProject: Int?
    @LocalState private var creatingProject = false
    @LocalState private var edited = false
    @LocalState private var discard: DiscardRequest?

    init(initialPage: SettingsPage = .general, initialProjectID: Int? = nil) {
        self.initialPage = initialPage
        self.initialProjectID = initialProjectID
        _page = State(initialValue: initialPage)
        _selectedProject = State(initialValue: initialProjectID)
    }

    private var agentID: Int { store.defaultAgent }

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Mark(size: 22)
                    Text("设置").font(.title2.bold())
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 16)

                ScrollView {
                    VStack(spacing: 3) {
                        ForEach(SettingsPage.allCases, id: \.self) { item in
                            if item == .projects || item == .data {
                                Divider().padding(.horizontal, 8).padding(.vertical, 7)
                            }
                            let selected = page == item
                            Button {
                                guard !selected else { return }
                                $discard.check(edited) { page = item }
                            } label: {
                                HStack(spacing: 10) {
                                    Image(systemName: item.icon).frame(width: 20)
                                        .foregroundStyle(selected ? Color.clay : Color.inkSecondary)
                                    Text(item.rawValue).fontWeight(selected ? .semibold : .regular)
                                }
                            }
                            .buttonStyle(RailButton(selected: selected))
                            .accessibilityAddTraits(selected ? [.isSelected] : [])
                        }
                    }
                }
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
                Divider().overlay(Color.hairline)
                content
            }
            .padding(22)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .tint(Color.clay)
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
        .disabled(store.managingData)
        .onAppear {
            page = initialPage
            if selectedProject == nil {
                selectedProject = initialProjectID ?? store.project ?? store.projects.first?.id
            }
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
    }

    private var header: some View {
        HStack(spacing: 12) {
            Text(page.rawValue)
                .font(.title2.bold())
            if edited { StatusPill(text: "未保存", tint: .clay) }

            Spacer()

            if page == .projects, !store.projects.isEmpty {
                SettingsChoice(title: "项目", icon: "folder",
                               value: store.projects.first { $0.id == selectedProject }?.name ?? "选择项目",
                               items: store.projects, selected: selectedProject, name: { $0.name }) { project in
                    $discard.check(edited) { selectedProject = project.id }
                }
                .frame(maxWidth: 220, alignment: .trailing)
                Button("新建项目", systemImage: "plus") {
                    $discard.check(edited) { creatingProject = true }
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .disabled(!store.online)
            }
        }
    }

    @ViewBuilder private var content: some View {
        switch page {
        case .general:
            if store.online || edited {
                GeneralSettings(id: agentID, tab: $generalTab).id(agentID)
            } else {
                ContentUnavailableView("本地服务未连接", systemImage: "bolt.slash")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        case .models:
            GlobalModelsView {
                $discard.check(edited) {
                    generalTab = .model
                    page = .general
                }
            }
        case .mcp:
            MCPSettingsView(agent: agentID).id(agentID)
        case .permissions:
            PermissionPanel(tools: {
                generalTab = .tools
                page = .general
            }, mcp: {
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
                    Button("新建项目…") { creatingProject = true }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(!store.online)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        case .automation:
            AutomationPanel()
        case .proposals, .knowledgeSync:
            if store.online {
                Group {
                    if page == .proposals { ProposalSettings() }
                    else { KnowledgeSyncSettings() }
                }
                .id(store.api.pipe.map(ObjectIdentifier.init))
            } else {
                ContentUnavailableView("本地服务未连接", systemImage: "bolt.slash")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        case .data:
            LocalDataSettings()
        }
    }

}

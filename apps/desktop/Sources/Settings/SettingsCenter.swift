import SwiftUI

enum SettingsPage: String, CaseIterable {
    case general = "调度 Agent"
    case models = "模型连接"
    case permissions = "工具与权限"
    case data = "数据与隐私"

    var icon: String {
        switch self {
        case .general: "person.crop.circle"
        case .models: "square.stack.3d.up"
        case .permissions: "lock.shield"
        case .data: "externaldrive"
        }
    }
}

private enum PermissionTab: String, CaseIterable {
    case access = "访问权限"
    case tools = "内置工具"
    case mcp = "MCP 服务"
    case execution = "高级执行"
}

private enum DataTab: String, CaseIterable {
    case backup = "备份与恢复"
    case sync = "经验同步"
}

/// 全局设置只管理跨会话的偏好。项目、计划和执行记录各有自己的入口。
struct SettingsCenter: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var page: SettingsPage
    @LocalState private var permissionTab = PermissionTab.access
    @LocalState private var dataTab = DataTab.backup
    @LocalState private var syncAvailable: Bool?
    @LocalState private var edited = false
    @LocalState private var discard: DiscardRequest?

    init(initialPage: SettingsPage = .general) {
        _page = State(initialValue: initialPage)
    }

    private func navigate(_ next: SettingsPage, tab: PermissionTab = .access) {
        guard page != next else { return }
        $discard.check(edited) {
            permissionTab = tab
            dataTab = .backup
            page = next
        }
    }

    /// 离开独立保存的编辑器之前确认放弃，避免改动随着页签销毁。
    private func guarded<T: Equatable>(_ value: Binding<T>) -> Binding<T> {
        Binding(get: { value.wrappedValue }, set: { next in
            guard next != value.wrappedValue else { return }
            $discard.check(edited) { value.wrappedValue = next }
        })
    }

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Mark(size: 22)
                    Text("设置").font(.title2.bold())
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 16)

                ForEach(SettingsPage.allCases, id: \.self) { item in
                    let selected = page == item
                    Button { navigate(item) } label: {
                        HStack(spacing: 10) {
                            Image(systemName: item.icon).frame(width: 20)
                                .foregroundStyle(selected ? Color.clay : Color.inkSecondary)
                            Text(item.rawValue).fontWeight(selected ? .semibold : .regular)
                        }
                    }
                    .buttonStyle(RailButton(selected: selected))
                    .accessibilityAddTraits(selected ? [.isSelected] : [])
                }
                Spacer()
                Divider().overlay(Color.hairline).padding(.vertical, 4)
                Button("完成", systemImage: "checkmark") { $discard.check(edited) { dismiss() } }
                    .buttonStyle(RailButton())
                    .keyboardShortcut(.cancelAction)
            }
            .padding(14)
            .frame(width: 184)
            .background(Color.rail)

            Divider().overlay(Color.hairline)
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 12) {
                    Text(page.rawValue).font(.title2.bold())
                    if edited { StatusPill(text: "未保存", tint: .clay) }
                    Spacer()
                }
                Divider().overlay(Color.hairline)
                content.id(page)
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
    }

    private func agentForm(_ section: GeneralSettings.Section) -> some View {
        GeneralSettings(id: store.defaultAgent, section: section) { destination in
            navigate(destination, tab: .tools)
        }
        .id(store.defaultAgent)
    }

    @ViewBuilder private var content: some View {
        if !store.online && !edited && page != .data {
            ContentUnavailableView("本地服务未连接", systemImage: "bolt.slash")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        } else {
            switch page {
            case .general: agentForm(.general)
            case .models: GlobalModelsView { navigate(.general) }
            case .permissions:
                SettingsTabs(items: PermissionTab.allCases, selection: guarded($permissionTab), busy: false)
                switch permissionTab {
                case .access: agentForm(.access)
                case .tools: agentForm(.tools)
                case .mcp: MCPSettingsView(agent: store.defaultAgent).id(store.defaultAgent)
                case .execution: AssistantExecution(agent: store.defaultAgent).id(store.defaultAgent)
                }
            case .data:
                dataSettings
            }
        }
    }

    @ViewBuilder private var dataSettings: some View {
        VStack(alignment: .leading, spacing: 14) {
            if syncAvailable == true {
                SettingsTabs(items: DataTab.allCases, selection: guarded($dataTab), busy: false)
            }
            if dataTab == .sync, syncAvailable == true {
                KnowledgeSyncSettings()
            } else {
                LocalDataSettings()
            }
        }
        .task(id: store.api.pipe.map(ObjectIdentifier.init)) {
            guard store.online else { return }
            // 临时读取失败时仍可进入同步页重试，只有明确未安装插件才收起入口。
            let available = try? await store.api.knowledgeSync().available
            guard !Task.isCancelled else { return }
            syncAvailable = available ?? true
            if available == false { dataTab = .backup }
        }
    }
}

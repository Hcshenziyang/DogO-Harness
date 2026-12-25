import SwiftUI

struct PermissionMenu: View {
    let selection: PermissionMode?
    let effective: PermissionMode
    let inherit: String?
    var compact = false
    /// 运行中的回合。给出时选择立即作用于它，同时更新后续任务的会话选择。
    var running: Turn?
    var manage: (() -> Void)?
    let choose: (PermissionMode?) -> Void

    @EnvironmentObject private var store: Workspace
    @LocalState private var open = false

    private var runningDefault: PermissionMode? {
        running.map { store.permissions.mode(for: $0.agent_id) }
    }

    private var followsDefault: Bool {
        selection == nil && (running == nil || runningDefault == effective)
    }

    @discardableResult
    private func apply(_ mode: PermissionMode?) -> Bool {
        if (mode ?? runningDefault) == .full {
            let alert = NSAlert()
            alert.alertStyle = .warning
            alert.messageText = "启用完全放行？"
            alert.informativeText = "此范围内已授权的本地命令可免确认运行。未强制隔离时，可用你的系统权限读写工作区外文件、运行后台程序和访问网络。仅用于可信任务。"
            alert.addButton(withTitle: "取消")
            alert.addButton(withTitle: "启用完全放行")
            guard alert.runModal() == .alertSecondButtonReturn else { return false }
        }
        guard let running else { choose(mode); return true }
        Task { @MainActor in await store.setPermissionMode(mode, for: running) }
        return true
    }

    var body: some View {
        Button { open.toggle() } label: {
            HStack(spacing: 5) {
                Image(systemName: effective.icon)
                    .font(.system(size: 11.5))
                    .foregroundStyle(effective == .full ? Color.statusDanger : Color.inkSecondary)
                if !compact {
                    Text(effective.title)
                        .font(.system(size: 12.5, weight: .medium))
                        .foregroundStyle(effective == .full ? Color.statusDanger : Color.ink)
                    MenuChevron()
                }
            }
        }
        .buttonStyle(ComposerControlStyle(open: open, emphasized: effective == .full, tint: .statusDanger))
        .fixedSize()
        .popover(isPresented: $open, arrowEdge: .top) {
            popoverContent
        }
        .help("权限模式 · " + effective.title)
        .accessibilityLabel("权限模式 · " + effective.title)
        .accessibilityHint("选择权限模式")
    }

    private var popoverContent: some View {
        VStack(spacing: 0) {
            VStack(spacing: 1) {
                if let inherit {
                    Button {
                        if apply(nil) { open = false }
                    } label: {
                        optionRow(
                            icon: "arrow.uturn.backward",
                            title: inherit,
                            subtitle: "当前默认：" + effective.title,
                            selected: followsDefault,
                            warning: false
                        )
                    }
                    .buttonStyle(PickerRowStyle())
                    .accessibilityValue(followsDefault ? "已跟随" : "")

                    Divider()
                        .overlay(Color.hairline)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                }

                ForEach(PermissionMode.allCases, id: \.self) { mode in
                    let current = running == nil ? selection == mode : effective == mode && !followsDefault
                    Button {
                        if apply(mode) { open = false }
                    } label: {
                        optionRow(
                            icon: mode.icon,
                            title: mode.title,
                            subtitle: mode.menuDescription,
                            selected: current,
                            warning: mode == .full
                        )
                    }
                    .buttonStyle(PickerRowStyle())
                    .accessibilityLabel(mode.title)
                    .accessibilityValue(current ? "当前模式" : "")
                    .accessibilityAddTraits(current ? [.isSelected] : [])
                }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 6)

            Text("Computer Use 由助手的工具权限单独控制")
                .font(.caption).foregroundStyle(.secondary).padding(.bottom, 8)
            if let manage {
                Divider()
                    .overlay(Color.hairline)
                    .padding(.horizontal, 12)
                Button {
                    open = false
                    manage()
                } label: {
                    HStack(spacing: 9) {
                        Image(systemName: "gearshape")
                            .font(.system(size: 11.5))
                            .foregroundStyle(Color.inkSecondary)
                            .frame(width: 16)
                        Text("管理权限与工具…")
                            .font(.system(size: 12.5))
                            .foregroundStyle(Color.ink)
                        Spacer()
                    }
                    .padding(.horizontal, 14)
                    .frame(height: 36)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PickerRowStyle(radius: 0))
            }
        }
        .frame(width: 316)
    }

    private func optionRow(
        icon: String,
        title: String,
        subtitle: String,
        selected: Bool,
        warning: Bool
    ) -> some View {
        HStack(spacing: 10) {
            Image(systemName: icon)
                .font(.system(size: 13))
                .foregroundStyle(warning ? Color.statusDanger : Color.inkSecondary)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 12.5, weight: selected ? .medium : .regular))
                    .foregroundStyle(warning ? Color.statusDanger : Color.ink)
                Text(subtitle)
                    .font(.system(size: 10.5))
                    .foregroundStyle(Color.inkSecondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            if selected {
                Image(systemName: "checkmark")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.ink)
                    .frame(width: 14)
            }
        }
        .padding(.horizontal, 9)
        .frame(minHeight: 45)
        .contentShape(Rectangle())
    }
}

private extension PermissionMode {
    var menuDescription: String {
        switch self {
        case .readOnly: return "文件仅可读取，不能运行命令"
        case .manual: return "修改、命令和 MCP 调用前逐项确认"
        case .workspace: return "工作区内可自动修改和运行命令"
        case .full: return "本地命令免确认，可访问工作区外"
        }
    }
}

struct PermissionPanel: View {
    var tools: () -> Void
    var mcp: () -> Void
    @EnvironmentObject private var store: Workspace
    @LocalState private var showWindowOperations = false
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                SectionHeading(title: "权限与安全", subtitle: "会话选择优先于助手和全局默认。聊天栏可在运行中切换，下一步立刻生效。")
                SurfaceCard {
                    HStack {
                        Text("全局默认")
                        Spacer()
                        let mode = store.permissions.configured(nil) ?? .workspace
                        PermissionMenu(selection: mode, effective: mode, inherit: nil) {
                            store.permissions.setDefault($0, agent: nil)
                        }
                    }
                }
                Text("各模式的详细范围已放在下拉选项中。所有模式仍保留助手工具权限、显式禁止、强制审批与隔离规则。")
                    .font(.callout)
                    .foregroundStyle(Color.inkSecondary)
                    .fixedSize(horizontal: false, vertical: true)

                SectionHeading(title: "助手默认", subtitle: "未单独设置时跟随全局默认。")
                SurfaceCard(padding: 6) {
                    VStack(spacing: 2) {
                        ForEach(store.agents) { agent in
                            let configured = store.permissions.configured(agent.id)
                            HStack(spacing: 12) {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(agent.name)
                                        .font(.callout.weight(.medium))
                                        .foregroundStyle(Color.ink)
                                    Text(configured == nil ? "跟随全局" : "自定义模式")
                                        .font(.caption)
                                        .foregroundStyle(Color.inkSecondary)
                                }
                                Spacer(minLength: 8)
                                PermissionMenu(selection: configured, effective: store.permissions.mode(for: agent.id), inherit: "跟随全局") {
                                    store.permissions.setDefault($0, agent: agent.id)
                                }
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 5)
                        }
                    }
                }

                Divider()
                Text("当前助手 · " + (store.receiver?.name ?? "默认助手")).font(.headline)
                HStack(spacing: 8) {
                    Button("工具权限与执行设置", action: tools)
                    Button("MCP 服务", action: mcp)
                }
                Text("完全放行仅在当前窗口存活期内有效。运行中切换只影响后续步骤和会话默认值；已排队任务与恢复任务仍按提交时的模式执行。")
                    .font(.caption)
                    .foregroundStyle(Color.inkSecondary)
                    .fixedSize(horizontal: false, vertical: true)

                Divider()
                SectionHeading(title: "手动检查窗口", subtitle: "仅用于本机预览。到助手的工具权限中开启 Computer Use 即可自动操作。")
                Button("打开窗口操作…") { showWindowOperations = true }
            }.padding(24)
        }
        .sheet(isPresented: $showWindowOperations) { WindowOperationsPanel() }
    }
}

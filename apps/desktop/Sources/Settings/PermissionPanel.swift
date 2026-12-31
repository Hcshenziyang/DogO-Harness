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
        running == nil ? nil : store.permissions.mode
    }

    private var actual: PermissionMode {
        if let running { return running.task?.effective_mode ?? effective }
        if inherit != nil, let task = store.continuingTask {
            return task.actualMode(ceiling: task.continuationCeiling(effective))
        }
        return effective
    }

    private var permissionDescription: String {
        guard actual != effective else { return "权限模式 · " + effective.title }
        return "实际权限 · " + actual.title + "，选择的上限 · " + effective.title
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
                Image(systemName: actual.icon)
                    .font(.system(size: 11.5))
                    .foregroundStyle(effective == .full ? Color.statusDanger : Color.inkSecondary)
                if !compact {
                    Text(actual.title)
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
        .help(permissionDescription)
        .accessibilityLabel(permissionDescription)
        .accessibilityHint("选择权限模式")
    }

    private var popoverContent: some View {
        VStack(spacing: 0) {
            if let task = running?.task {
                VStack(alignment: .leading, spacing: 5) {
                    Text(task.title).font(.callout.weight(.semibold))
                    if let permission = task.permissionLabel { Text(permission) }
                    if let reason = task.limitReason {
                        Text(verbatim: reason).lineLimit(3).help(reason)
                    }
                    Text("下方调整主任务上限，调度限制仍会生效。")
                }
                .font(.caption).foregroundStyle(Color.inkSecondary)
                .frame(maxWidth: .infinity, alignment: .leading).padding(12)
                Divider()
            } else if inherit != nil, let task = store.continuingTask {
                VStack(alignment: .leading, spacing: 5) {
                    Text(task.continuationLabel(effective))
                    if let reason = task.limitReason { Text(verbatim: reason).lineLimit(3).help(reason) }
                    Text("继续时沿用上轮调度限制，主任务取两次选择中更严格的权限。")
                }
                .font(.caption).foregroundStyle(Color.inkSecondary).padding(10)
                Divider()
            }
            VStack(spacing: 1) {
                if let inherit {
                    Button {
                        if apply(nil) { open = false }
                    } label: {
                        optionRow(
                            icon: "arrow.uturn.backward",
                            title: inherit,
                            subtitle: "全局默认 · " + store.permissions.mode.title,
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

            Text("主任务权限也约束调度、临时执行和桌面操作")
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
        case .readOnly: return "禁用写入、命令、MCP 和桌面操作"
        case .manual: return "修改、命令、外部写入和桌面操作须审批"
        case .workspace: return "工作区内可自动执行，桌面操作须审批"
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
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text("默认权限").font(.headline).foregroundStyle(Color.ink)
                            Spacer()
                            let mode = store.permissions.mode
                            PermissionMenu(selection: mode, effective: mode, inherit: nil) {
                                store.permissions.setDefault($0)
                            }
                        }
                        Text("会话权限是调度上限。工具授权、显式禁止、强制审批和隔离规则始终生效。")
                        Divider()
                        Label("全局默认会保存。会话单独选择的完全放行在退出后失效，新分支不继承。", systemImage: "lock.shield")
                        Label("运行中切换会影响本轮和后续任务。已排队任务只会收紧权限。", systemImage: "clock")
                    }
                    .font(.callout)
                    .foregroundStyle(Color.inkSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                }
                SurfaceCard(padding: 5) {
                    VStack(spacing: 0) {
                        SettingsLink(title: "工具权限与执行设置", icon: "slider.horizontal.3", action: tools)
                        Divider().padding(.leading, 40)
                        SettingsLink(title: "MCP 服务", icon: "puzzlepiece.extension", action: mcp)
                        Divider().padding(.leading, 40)
                        SettingsLink(title: "手动检查窗口", icon: "macwindow", detail: "仅限本机预览") {
                            showWindowOperations = true
                        }
                    }
                }
            }.padding(2)
        }
        .sheet(isPresented: $showWindowOperations) { WindowOperationsPanel() }
    }
}

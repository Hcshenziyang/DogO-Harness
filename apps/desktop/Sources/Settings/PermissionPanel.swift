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

    private var runningDefault: PermissionMode? {
        running.map { store.permissions.mode(for: $0.agent_id) }
    }

    private var followsDefault: Bool {
        selection == nil && (running == nil || runningDefault == effective)
    }

    private func apply(_ mode: PermissionMode?) {
        if (mode ?? runningDefault) == .full {
            let alert = NSAlert()
            alert.alertStyle = .warning
            alert.messageText = "启用完全放行？"
            alert.informativeText = "此范围内已授权的本地命令可免确认运行。未强制隔离时，可用你的系统权限读写工作区外文件、运行后台程序和访问网络。仅用于可信任务。"
            alert.addButton(withTitle: "取消")
            alert.addButton(withTitle: "启用完全放行")
            guard alert.runModal() == .alertSecondButtonReturn else { return }
        }
        guard let running else { choose(mode); return }
        Task { @MainActor in await store.setPermissionMode(mode, for: running) }
    }

    var body: some View {
        Menu {
            if let inherit {
                Button { apply(nil) } label: {
                    Label(inherit, systemImage: followsDefault ? "checkmark" : "arrow.uturn.backward")
                }
                Divider()
            }
            ForEach(PermissionMode.allCases, id: \.self) { mode in
                Button {
                    apply(mode)
                } label: {
                    let current = running == nil ? selection == mode : effective == mode && !followsDefault
                    Label(mode.title, systemImage: current ? "checkmark" : mode.icon)
                }
            }
            if let manage {
                Divider()
                Button("管理权限与工具…", systemImage: "gearshape", action: manage)
            }
        } label: {
            HStack(spacing: 4) {
                Image(systemName: effective.icon)
                if !compact { Text(effective.title).lineLimit(1) }
            }
            .font(.system(size: 13))
            .foregroundStyle(effective == .full ? Color.statusDanger : Color.inkSecondary)
            .padding(.horizontal, 10).padding(.vertical, 5)
            .background(Color.primary.opacity(0.045), in: Capsule())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .accessibilityLabel("权限模式 · " + effective.title)
    }
}

struct PermissionPanel: View {
    var tools: () -> Void
    var mcp: () -> Void
    @EnvironmentObject private var store: Workspace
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
                VStack(alignment: .leading, spacing: 8) {
                    Text("只读 · 允许文件读取与搜索，关闭写入、命令、MCP 和委派。")
                    Text("手动审批 · 命令、写入与 MCP 调用逐次确认。")
                    Text("工作区信任 · 前台命令默认在沙箱内自动执行，可修改和删除工作区文件。宿主执行需逐次确认。后台服务、删除文件工具和可写 MCP 调用仍需确认。")
                    Text("完全放行 · 已授权的本地命令免确认，可能访问工作区外文件和网络。")
                    Text("所有模式保留助手工具权限、强制隔离、显式禁止和强制审批规则。外部执行仍需确认。")
                }.font(.callout).foregroundStyle(Color.inkSecondary)
                Text("助手默认").font(.headline)
                ForEach(store.agents) { agent in
                    HStack {
                        Text(agent.name)
                        Spacer()
                        let configured = store.permissions.configured(agent.id)
                        if configured == nil { Text("跟随全局").foregroundStyle(.secondary) }
                        PermissionMenu(selection: configured, effective: store.permissions.mode(for: agent.id), inherit: "跟随全局") {
                            store.permissions.setDefault($0, agent: agent.id)
                        }
                    }
                }
                Divider()
                Text("当前助手 · " + (store.receiver?.name ?? "默认助手")).font(.headline)
                HStack {
                    Button("工具权限与执行设置", action: tools)
                    Button("MCP 服务", action: mcp)
                }
                Text("会话选择会自动保存；完全放行仅在当前窗口存活期内有效，退出后失效。运行中切换会更新当前回合的后续步骤和会话选择。待确认的操作和已排队的任务保持原模式。恢复任务沿用提交时的模式。")
                    .font(.caption).foregroundStyle(.secondary)
            }.padding(24)
        }
    }
}

import SwiftUI

struct PermissionMenu: View {
    let selection: PermissionMode?
    let effective: PermissionMode
    let inherit: String?
    var compact = false
    let choose: (PermissionMode?) -> Void

    var body: some View {
        Menu {
            if let inherit {
                Button { choose(nil) } label: {
                    Label(inherit, systemImage: selection == nil ? "checkmark" : "arrow.uturn.backward")
                }
                Divider()
            }
            ForEach(PermissionMode.allCases, id: \.self) { mode in
                Button {
                    if mode == .full {
                        let alert = NSAlert()
                        alert.alertStyle = .warning
                        alert.messageText = "启用完全放行？"
                        alert.informativeText = "此范围内已授权的本地命令可免确认运行。未强制隔离时，可用你的系统权限读写工作区外文件、运行后台程序和访问网络。仅用于可信任务。"
                        alert.addButton(withTitle: "取消")
                        alert.addButton(withTitle: "启用完全放行")
                        guard alert.runModal() == .alertSecondButtonReturn else { return }
                    }
                    choose(mode)
                } label: {
                    Label(mode.title, systemImage: selection == mode ? "checkmark" : mode.icon)
                }
            }
        } label: {
            HStack(spacing: 4) {
                Image(systemName: effective.icon)
                if !compact { Text(effective.title).lineLimit(1) }
            }
            .foregroundStyle(effective == .full ? Color.statusDanger : Color.inkSecondary)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .accessibilityLabel("权限模式 · " + effective.title)
    }
}

struct PermissionPanel: View {
    @EnvironmentObject private var store: Workspace
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                SectionHeading(title: "权限与安全", subtitle: "会话选择优先于助手和全局默认。切换仅影响新提交的任务，恢复任务沿用原模式。")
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
                    Text("工作区信任 · 常用查询和构建命令在沙箱内自动执行。删除文件和可写 MCP 调用需确认，其余命令按已有授权或询问。构建可运行项目代码并修改目录内文件。")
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
                Text("在输入框切换当前会话模式，重启后恢复默认。助手可用工具和沙箱设置在「助手与技能 → 工具权限」中管理。")
                    .font(.caption).foregroundStyle(.secondary)
            }.padding(24)
        }
    }
}

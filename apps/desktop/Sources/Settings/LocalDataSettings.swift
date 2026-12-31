import SwiftUI

struct LocalDataSettings: View {
    @EnvironmentObject private var store: Workspace
    @LocalState private var result: URL?
    @LocalState private var problem: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            SurfaceCard {
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        Label("备份数据", systemImage: "externaldrive").font(.headline)
                        Spacer()
                        Button("备份到文件夹…") { choose(restore: false) }
                            .buttonStyle(SoftPillStyle(tint: .clay))
                    }
                    Text("包含模型、项目设置、会话、运行记录、权限、文档和窗口草稿。外部目录、模型连接配置、登录凭据和独立技能文件除外。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                    Label("备份未加密，可能包含敏感信息，请妥善保管。", systemImage: "lock.open")
                        .font(.callout).foregroundStyle(Color.statusWarning)
                    Divider()
                    HStack {
                        SectionHeading(title: "恢复数据", subtitle: "将覆盖本地记录和授权。仅使用可信的同版本备份。")
                        Spacer()
                        Button("从备份恢复…") { choose(restore: true) }
                            .buttonStyle(SoftPillStyle(tint: .inkSecondary))
                    }
                }
            }
            .disabled(!store.online || store.sending)
            if store.managingData { ProgressView().controlSize(.small) }
            if let result {
                Text("备份已保存").font(.headline)
                Text(result.path).textSelection(.enabled)
                Button("在访达中显示") { NSWorkspace.shared.activateFileViewerSelecting([result]) }
                    .buttonStyle(SoftPillStyle())
            }
            if let problem {
                Text(problem).foregroundStyle(Color.statusDanger).textSelection(.enabled)
            }
            Spacer()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func choose(restore: Bool) {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = !restore
        panel.prompt = restore ? "选择备份目录" : "保存到这里"
        guard panel.runModal() == .OK, let folder = panel.url else { return }
        if restore {
            let warning = NSAlert()
            warning.alertStyle = .warning
            warning.messageText = "恢复本地数据并退出 DogO？"
            warning.informativeText = "将用以下备份覆盖记录、文档、草稿和权限。恢复前会自动备份当前数据，项目文件保持原样。\n\n\(folder.path)"
            warning.addButton(withTitle: "取消")
            warning.addButton(withTitle: "恢复并退出")
            guard warning.runModal() == .alertSecondButtonReturn else { return }
        }
        problem = nil
        result = nil
        Task {
            do {
                let saved = try await store.manageData(in: folder, restore: restore)
                if restore {
                    let success = NSAlert()
                    success.messageText = "已恢复，重新打开 DogO 即可使用"
                    success.informativeText = "恢复前的数据已备份到\n\(saved.path)"
                    success.addButton(withTitle: "退出 DogO")
                    success.runModal()
                    NSApp.terminate(nil)
                } else { result = saved }
            } catch { problem = error.localizedDescription }
        }
    }
}

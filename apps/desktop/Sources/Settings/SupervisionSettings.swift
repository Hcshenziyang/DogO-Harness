import SwiftUI

/// 调度开关独立保存到用户策略文件，不提交系统提示词或其他未保存的表单内容。
struct SupervisionSettings: View {
    @EnvironmentObject private var store: Workspace
    @LocalState private var saving = false
    @LocalState private var saved = false
    @LocalState private var loading = false
    @LocalState private var status: Supervision.PolicyStatus?
    @LocalState private var issue: String?
    @LocalState private var revision = 0

    private var policy: URL? { store.api.pipe?.policyURL }
    private var usesCLI: Bool { store.receiver?.model.hasPrefix("cli/") == true }

    var body: some View {
        SurfaceCard(padding: 16) {
            VStack(alignment: .leading, spacing: 16) {
                scheduling
                if let warning = issue ?? status?.issue {
                    Label(warning, systemImage: "exclamationmark.triangle")
                        .font(.callout).foregroundStyle(Color.statusWarning)
                        .textSelection(.enabled)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .task(id: revision) {
            guard !saving else { return }
            loading = true
            defer { loading = false }
            do {
                let updated: Supervision.PolicyStatus = try await store.api.read("supervisor/policy")
                try Task.checkCancellation()
                status = updated
                store.schedulingEnabled = updated.enabled
                issue = nil
            } catch {
                guard !Task.isCancelled else { return }
                status = nil
                issue = "无法读取执行策略。" + error.localizedDescription
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            // 用户从外部编辑器回来时自动刷新开关状态，不改动尚未保存的系统提示词。
            if !saving { revision += 1 }
        }
        .task(id: saved) {
            guard saved else { return }
            try? await Task.sleep(for: .seconds(1.6))
            if !Task.isCancelled { saved = false }
        }
    }

    @ViewBuilder private var toggle: some View {
        if let status, !status.version.isEmpty {
            let value = status.enabled
            if saving {
                ProgressView().controlSize(.small)
            } else if saved {
                StatusPill(text: "已保存", tint: .statusSuccess, icon: "checkmark")
            }
            Toggle("执行策略", isOn: Binding(get: { value }, set: { newValue in
                if newValue != value { save(newValue, previous: status) }
            }))
            .labelsHidden()
            .toggleStyle(PolicySwitchStyle())
            .accessibilityLabel("执行策略")
            .help("切换后自动保存")
            .disabled(loading || saving)
        } else if status != nil {
            Text("不可用").font(.callout).foregroundStyle(Color.inkSecondary)
        } else if loading {
            ProgressView().controlSize(.small)
        }
    }

    private func save(_ value: Bool, previous: Supervision.PolicyStatus) {
        guard !loading, !saving else { return }
        saving = true
        saved = false
        issue = nil
        Task { @MainActor in
            defer { saving = false }
            do {
                let current: Supervision.PolicyStatus = try await store.api.read(
                    "supervisor/policy", "PUT", ["version": previous.version, "enabled": value]
                )
                status = current
                store.schedulingEnabled = current.enabled
                if current.issue == nil { saved = true }
            } catch {
                // 写入失败或另一窗口先修改时，优先显示重新读到的状态。读取也失败则保留原值。
                let fresh: Supervision.PolicyStatus? = try? await store.api.read("supervisor/policy")
                status = fresh ?? previous
                store.schedulingEnabled = (fresh ?? previous).enabled
                issue = fresh?.issue ?? error.localizedDescription
            }
        }
    }

    private var scheduling: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 9) {
                Label("执行策略", systemImage: "arrow.triangle.branch")
                    .font(.headline).foregroundStyle(Color.ink, Color.clay)
                Spacer()
                if let policy {
                    Button("编辑策略") { openRules(policy) }
                        .buttonStyle(SoftPillStyle())
                        .disabled(saving)
                }
                options.disabled(saving)
                toggle
            }
            if usesCLI {
                Text("命令行模型只支持直接回答，无法分派任务。")
                    .font(.callout).foregroundStyle(Color.statusWarning)
            } else if status?.enabled == false {
                Text("已关闭分工协作，由当前会话所选模型直接处理任务。")
            } else if status?.enabled == true {
                Text("调度 Agent 会按你的策略决定何时分工、用哪些模型，以及是否需要复核。")
                HStack(spacing: 8) {
                    Text("示例").font(.caption.weight(.medium)).foregroundStyle(Color.clay)
                    Text("写报告时，让一个 Agent 整理资料，另一个核对来源。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 7))
            }
        }
    }

    private var options: some View {
        Menu {
            if let policy {
                Button("在访达中显示策略文件", systemImage: "folder") {
                    NSWorkspace.shared.activateFileViewerSelecting([policy])
                }
                Button("复制策略文件路径", systemImage: "doc.on.doc") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(policy.path, forType: .string)
                }
                Divider()
            }
            Button("重新读取策略", systemImage: "arrow.clockwise") { revision += 1 }
        } label: {
            Image(systemName: "ellipsis").frame(width: 28, height: 28)
                .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .frame(width: 28, height: 28).tint(Color.inkSecondary)
        .accessibilityLabel("更多执行策略选项")
        .help("管理策略文件")
    }

    private func openRules(_ url: URL) {
        let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
        guard values?.isRegularFile == true, values?.isSymbolicLink == false,
              NSWorkspace.shared.open(url) else {
            issue = "无法打开执行策略，请检查文件和访问权限。"
            return
        }
        issue = nil
    }
}

/// 同时使用滑块位置和主题色表示状态。在非活动窗口中仍能区分开启、关闭和不可用。
private struct PolicySwitchStyle: ToggleStyle {
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        Button { configuration.isOn.toggle() } label: {
            Capsule()
                .fill(configuration.isOn ? Color.clay : Color.inkSecondary.opacity(0.32))
                .frame(width: 38, height: 22)
                .overlay(alignment: configuration.isOn ? .trailing : .leading) {
                    Circle().fill(.white).frame(width: 18, height: 18)
                        .shadow(color: .black.opacity(0.12), radius: 1, y: 1)
                        .padding(2)
                }
                .padding(.vertical, 3)
                .contentShape(Rectangle())
                .motion(.state, value: configuration.isOn)
        }
        .buttonStyle(.plain)
        .opacity(isEnabled ? 1 : 0.5)
        .accessibilityRepresentation {
            Toggle(isOn: configuration.$isOn) { configuration.label }.toggleStyle(.switch)
        }
    }
}

import SwiftUI

/// 调度开关独立保存到用户规则文件，不提交常用指令或其他未保存的表单内容。
struct SupervisionSettings: View {
    @EnvironmentObject private var store: Workspace
    private enum Option: String {
        case enabled, reflection
        var title: String { self == .enabled ? "任务调度" : "自动复盘" }
    }

    @LocalState private var saving: Option?
    @LocalState private var saved: Option?
    @LocalState private var loading = false
    @LocalState private var status: Supervision.PolicyStatus?
    @LocalState private var issue: String?
    @LocalState private var revision = 0
    @LocalState private var showingHelp = false
    @LocalState private var noSuggestions = false

    private var policy: URL? { store.api.pipe?.policyURL }
    private var usesCLI: Bool { store.selectedModel?.hasPrefix("cli/") == true }

    var body: some View {
        SurfaceCard(padding: 16) {
            VStack(alignment: .leading, spacing: 16) {
                scheduling
                Divider().overlay(Color.hairline)
                reflection
                if let warning = issue ?? status?.issue {
                    Label(warning, systemImage: "exclamationmark.triangle")
                        .font(.callout).foregroundStyle(Color.statusWarning)
                        .textSelection(.enabled)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
        }
        .task(id: revision) {
            guard saving == nil else { return }
            loading = true
            defer { loading = false }
            do {
                let updated: Supervision.PolicyStatus = try await store.api.read("supervisor/policy")
                try Task.checkCancellation()
                status = updated
                issue = nil
            } catch {
                guard !Task.isCancelled else { return }
                status = nil
                issue = "无法读取调度规则。" + error.localizedDescription
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            // 用户从外部编辑器回来时自动刷新开关状态，不改动尚未保存的常用指令。
            if saving == nil { revision += 1 }
        }
        .task(id: saved) {
            guard saved != nil else { return }
            try? await Task.sleep(for: .seconds(1.6))
            if !Task.isCancelled { saved = nil }
        }
    }

    @ViewBuilder private func toggle(_ option: Option) -> some View {
        if let status, !status.version.isEmpty {
            let value = option == .enabled ? status.enabled : status.reflectionEnabled
            if saving == option {
                ProgressView().controlSize(.small)
            } else if saved == option {
                StatusPill(text: "已保存", tint: .statusSuccess, icon: "checkmark")
            }
            Toggle(option.title, isOn: Binding(get: { value }, set: { newValue in
                if newValue != value { save(option, newValue, previous: status) }
            }))
            .labelsHidden()
            .toggleStyle(PolicySwitchStyle())
            .accessibilityLabel(option.title)
            .help("切换后自动保存")
            .disabled(loading || saving != nil || (option == .reflection && !status.enabled))
        } else if status != nil {
            Text("不可用").font(.callout).foregroundStyle(Color.inkSecondary)
        } else if loading {
            ProgressView().controlSize(.small)
        }
    }

    private func save(_ option: Option, _ value: Bool, previous: Supervision.PolicyStatus) {
        guard !loading, saving == nil else { return }
        saving = option
        saved = nil
        issue = nil
        Task { @MainActor in
            defer { saving = nil }
            do {
                let current: Supervision.PolicyStatus = try await store.api.read(
                    "supervisor/policy", "PUT", ["version": previous.version, option.rawValue: value]
                )
                status = current
                if current.issue == nil { saved = option }
            } catch {
                // 写入失败或另一窗口先修改时，优先显示重新读到的状态。读取也失败则保留原值。
                let fresh: Supervision.PolicyStatus? = try? await store.api.read("supervisor/policy")
                status = fresh ?? previous
                issue = fresh?.issue ?? error.localizedDescription
            }
        }
    }

    private func heading(_ title: String, icon: String) -> some View {
        Label {
            Text(title)
        } icon: {
            Image(systemName: icon).foregroundStyle(Color.clay).frame(width: 16)
        }
        .font(.headline)
    }

    private var scheduling: some View {
        VStack(alignment: .leading, spacing: 9) {
            HStack(spacing: 9) {
                heading("任务调度", icon: "arrow.triangle.branch")
                Spacer()
                options.disabled(saving != nil)
                toggle(.enabled)
            }
            if let status, !status.enabled {
                Text("当前由所选模型直接处理任务。开启调度后，DogO 可以安排多个 Agent 协作。")
            } else {
                Text("DogO 会按你的规则选择模型、安排分工，并在交付前检查结果。")
            }
            HStack(spacing: 8) {
                Text("示例").font(.caption.weight(.medium)).foregroundStyle(Color.clay)
                Text("写报告时，让一个 Agent 整理资料，另一个核对来源。")
                    .font(.callout).foregroundStyle(Color.inkSecondary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 7))
            if usesCLI {
                Text("当前对话使用命令行模型，无法调度其他 Agent 或使用 DogO 工具。")
                    .font(.callout).foregroundStyle(Color.statusWarning)
            }
        }
    }

    private var reflection: some View {
        VStack(alignment: .leading, spacing: 9) {
            HStack(spacing: 9) {
                heading("自动复盘", icon: "lightbulb")
                Spacer()
                if let policy {
                    Button("查看建议") { openSuggestions(policy) }
                        .buttonStyle(SoftPillStyle())
                        .accessibilityLabel("查看复盘建议")
                        .help("在访达中查看复盘建议")
                        .popover(isPresented: $noSuggestions) {
                            Text("暂无复盘建议").padding(16)
                        }
                }
                Button("复盘设置", systemImage: "info.circle") { showingHelp.toggle() }
                    .labelStyle(.iconOnly).buttonStyle(ToolbarIconStyle())
                    .help("了解复盘范围")
                    .popover(isPresented: $showingHelp, arrowEdge: .trailing) { help }
                toggle(.reflection)
            }
            if let status, !status.enabled {
                Text("开启任务调度后，才能使用自动复盘。")
            } else {
                Text("DogO 会在空闲时回顾任务，总结经验，供以后处理类似任务时参考。")
                Label("复盘会将获准使用的对话和工具结果发给原模型，可能包含文件内容并产生额外用量。", systemImage: "lock.shield")
                    .font(.callout).foregroundStyle(Color.inkSecondary)
            }
        }
    }

    private var options: some View {
        Menu {
            if let policy {
                Button("编辑调度规则", systemImage: "square.and.pencil") { openRules(policy) }
                Button("在访达中显示规则文件", systemImage: "folder") {
                    NSWorkspace.shared.activateFileViewerSelecting([policy])
                }
                Button("复制规则文件路径", systemImage: "doc.on.doc") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(policy.path, forType: .string)
                }
                Divider()
            }
            Button("重新读取规则", systemImage: "arrow.clockwise") { revision += 1 }
        } label: {
            Image(systemName: "ellipsis").frame(width: 28, height: 28)
                .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .frame(width: 28, height: 28).tint(Color.inkSecondary)
        .accessibilityLabel("更多调度选项")
        .help("编辑调度规则或管理规则文件")
    }

    private var help: some View {
        VStack(alignment: .leading, spacing: 9) {
            Text("复盘范围").font(.headline)
            Text("复盘遵循「工具与权限 → 访问权限」中的历史访问设置。选择「对话和工具记录」后，DogO 可以参考同一项目、目录和模型连接下的经验。")
            Text("复盘建议不会自动改写调度规则。")
            Text("关闭自动复盘也会暂停记录和复用经验。")
        }
        .font(.callout).lineSpacing(3).frame(width: 290, alignment: .leading).padding(16)
        .textSelection(.enabled)
    }

    private func openRules(_ url: URL) {
        let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
        guard values?.isRegularFile == true, values?.isSymbolicLink == false,
              NSWorkspace.shared.open(url) else {
            issue = "无法打开调度规则，请检查文件和访问权限。"
            return
        }
        issue = nil
    }

    private func openSuggestions(_ url: URL) {
        let folder = url.deletingLastPathComponent().appendingPathComponent("candidates")
        do {
            let values = try folder.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
            guard values.isDirectory == true, values.isSymbolicLink == false,
                  NSWorkspace.shared.open(folder) else {
                issue = "无法打开复盘建议文件夹。"
                return
            }
            issue = nil
        } catch CocoaError.fileReadNoSuchFile {
            noSuggestions = true
        } catch {
            issue = "无法读取复盘建议。" + error.localizedDescription
        }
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

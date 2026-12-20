import SwiftUI

struct AssistantExecution: View {
    let agent: Int
    var onClose: (() -> Void)? = nil
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var value: ExecutionSettings?
    @LocalState private var original: ExecutionSettings.Rules?
    @LocalState private var discard: DiscardRequest?
    private var edited: Bool {
        guard let original else { return false }
        return value?.rules != original || commands != original.allow_commands.joined(separator: "\n")
            || execution != original.execution || transfer != original.transfer.joined(separator: "\n")
    }
    @LocalState private var commands = ""
    @LocalState private var execution = ""
    @LocalState private var transfer = ""
    @LocalState private var busy = false
    @LocalState private var issue: String?
    private var path: String { "agents/\(agent)/execution" }
    private func flag(_ key: WritableKeyPath<ExecutionSettings.Rules, Bool>) -> Binding<Bool> {
        Binding(get: { value?.rules[keyPath: key] ?? false }, set: { value?.rules[keyPath: key] = $0 })
    }

    private func close() {
        if let onClose { onClose() } else { dismiss() }
    }

    @ViewBuilder private var isolationOptions: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: ClientFeatures.isVisible(.collaboration) ? "沙箱与协作约束" : "沙箱设置")
                Toggle("所有本地命令都在隔离环境中执行", isOn: flag(\.sandbox))
                if ClientFeatures.isVisible(.collaboration) {
                    Toggle("协作时允许子助手申请隔离命令", isOn: flag(\.child_commands))
                    Toggle("协作时允许子助手使用自身已授权的 MCP", isOn: flag(\.child_mcp))
                    Text("协作选项需要主助手和子助手双方开启。外部 MCP 有独立的访问范围。")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }

                Divider().overlay(Color.hairline).padding(.vertical, 2)

                SectionHeading(title: "前台命令执行环境")
                TextField("留空使用本机，或 docker:镜像、vm:实例、ssh:主机别名", text: $execution)
                    .textFieldStyle(.roundedBorder)
                if !execution.isEmpty {
                    Text("外部执行需要每次确认。仅传输下列文件，每行一个相对路径。SSH 或 Multipass 目标应为可信的独立 Linux 环境，可能具备网络权限。")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                    TextEditor(text: $transfer)
                        .font(.system(size: 12.5, design: .monospaced))
                        .frame(height: 76)
                        .padding(6)
                        .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline, lineWidth: 1))
                }
            }
        }
    }

    @ViewBuilder private var allowedCommands: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 8) {
                SectionHeading(
                    title: "自动允许的完整命令",
                    subtitle: "每行一条，完整匹配。在此助手的所有工作目录中，列表内的命令只在隔离环境中自动执行。"
                )
                TextEditor(text: $commands)
                    .font(.system(size: 13, design: .monospaced))
                    .frame(height: 104)
                    .padding(6)
                    .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline, lineWidth: 1))
            }
        }
    }

    private func grantDescription(_ grant: ExecutionSettings.Grant) -> String {
        let scope = ExecutionSettings.scopeLabel(grant.scope)
        let target = grant.isolated ? "隔离" : "宿主"
        let expiry = Date(timeIntervalSince1970: Double(grant.expires_at)).formatted()
        return "\(scope) · \(target) · \(expiry) 到期"
    }

    private func grantRow(_ grant: ExecutionSettings.Grant) -> some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: grant.command).font(.callout.monospaced()).textSelection(.enabled)
                Text(verbatim: grant.directory).font(.caption).foregroundStyle(Color.inkSecondary).textSelection(.enabled)
                Text(grantDescription(grant)).font(.caption).foregroundStyle(Color.inkSecondary)
            }
            Spacer()
            Button("撤销") { Task { await revoke(grant.id) } }
                .buttonStyle(SoftPillStyle(tint: .statusDanger))
        }
        .padding(.vertical, 4)
    }

    private func settings(_ access: ExecutionSettings) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                isolationOptions
                allowedCommands
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            SectionHeading(title: "临时授权")
                            Spacer()
                            StatusPill(text: "\(access.grants.count) 项", tint: .inkSecondary)
                        }
                        if access.grants.isEmpty {
                            Text("当前没有临时命令授权。")
                                .font(.callout)
                                .foregroundStyle(Color.inkSecondary)
                        } else {
                            ForEach(access.grants) { grant in
                                grantRow(grant)
                                if grant.id != access.grants.last?.id {
                                    Divider().overlay(Color.hairline)
                                }
                            }
                        }
                    }
                }
            }
            .padding(2)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if onClose == nil {
                let name = store.agents.first { $0.id == agent }?.name ?? "助手"
                Label(name + " · 执行设置", systemImage: "lock.shield").font(.title2.bold())
            }
            Text("设置适用于此助手的所有工作目录。保存后会清除此助手的全部临时授权。")
                .font(.callout)
                .foregroundStyle(Color.inkSecondary)
            if let value {
                settings(value)
            } else if busy {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger)
            }
            HStack {
                Spacer()
                Button("关闭") { $discard.check(edited, then: close) }.keyboardShortcut(.cancelAction)
                Button("保存执行设置") { Task { await save() } }
                    .buttonStyle(.borderedProminent)
                    .disabled(value == nil)
                    .keyboardShortcut(.defaultAction)
            }
        }
        .disabled(busy)
        .preference(key: EditedForm.self, value: edited)
        .confirmDiscard($discard)
        .task { await load() }
    }

    private func load() async {
        busy = true
        defer { busy = false }
        do {
            let access: ExecutionSettings = try await store.api.read(path)
            original = access.rules
            value = access
            execution = access.rules.execution
            transfer = access.rules.transfer.joined(separator: "\n")
            commands = access.rules.allow_commands.joined(separator: "\n")
        } catch { issue = error.localizedDescription }
    }

    private func revoke(_ id: Int) async {
        busy = true
        defer { busy = false }
        do {
            _ = try await store.api.request(path + "/\(id)", "DELETE")
            value?.grants.removeAll { $0.id == id }
            issue = nil
        } catch { issue = error.localizedDescription }
    }

    private func save() async {
        guard var rules = value?.rules else { return }
        rules.execution = execution
        rules.transfer = execution.isEmpty ? [] : transfer.split(separator: "\n").map(String.init)
        rules.allow_commands = commands.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        busy = true
        defer { busy = false }
        do {
            let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(rules)) as? [String: Any]
            _ = try await store.api.request(path, "PUT", body)
            close()
        } catch { issue = error.localizedDescription }
    }
}

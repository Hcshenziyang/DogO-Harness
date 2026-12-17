import SwiftUI

struct AssistantExecution: View {
    let agent: Int
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var value: ExecutionSettings?
    @LocalState private var commands = ""
    @LocalState private var execution = ""
    @LocalState private var transfer = ""
    @LocalState private var busy = false
    @LocalState private var issue: String?
    private var path: String { "agents/\(agent)/execution" }
    private func flag(_ key: WritableKeyPath<ExecutionSettings.Rules, Bool>) -> Binding<Bool> {
        Binding(get: { value?.rules[keyPath: key] ?? false }, set: { value?.rules[keyPath: key] = $0 })
    }

    @ViewBuilder private var isolationOptions: some View {
        Toggle("所有本地命令都在隔离环境中执行", isOn: flag(\.sandbox))
        Toggle("协作时允许子助手申请隔离命令", isOn: flag(\.child_commands))
        Toggle("协作时允许子助手使用自身已授权的 MCP", isOn: flag(\.child_mcp))
        Text("协作选项需要主助手和子助手双方开启。外部 MCP 有独立的访问范围。").font(.caption)
        Text("前台命令执行环境").font(.headline)
        TextField("留空使用本机，或 docker:镜像、vm:实例、ssh:主机别名", text: $execution)
        if !execution.isEmpty {
            Text("外部执行需要每次确认。仅传输下列文件，每行一个相对路径。SSH 或 Multipass 目标应为可信的独立 Linux 环境，可能具备网络权限。").font(.caption)
            TextEditor(text: $transfer).frame(height: 72)
        }
    }

    @ViewBuilder private var allowedCommands: some View {
        Text("自动允许的完整命令").font(.headline)
        Text("每行一条，完整匹配。在此助手的所有工作目录中，列表内的命令只在隔离环境中自动执行。").font(.caption)
        TextEditor(text: $commands).font(.system(size: 13, design: .monospaced)).frame(height: 94)
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(.secondary.opacity(0.25)))
    }

    private func grantDescription(_ grant: ExecutionSettings.Grant) -> String {
        let scope = ExecutionSettings.scopeLabel(grant.scope)
        let target = grant.isolated ? "隔离" : "宿主"
        let expiry = Date(timeIntervalSince1970: Double(grant.expires_at)).formatted()
        return "\(scope) · \(target) · \(expiry) 到期"
    }

    private func grantRow(_ grant: ExecutionSettings.Grant) -> some View {
        HStack {
            VStack(alignment: .leading) {
                Text(verbatim: grant.command).font(.body.monospaced()).textSelection(.enabled)
                Text(verbatim: grant.directory).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                Text(grantDescription(grant)).font(.caption)
            }
            Spacer()
            Button("撤销") { Task { await revoke(grant.id) } }
        }
    }

    private func settings(_ access: ExecutionSettings) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                isolationOptions
                allowedCommands
                Divider()
                Text("临时授权 · \(access.grants.count)").font(.headline)
                ForEach(access.grants) { grant in grantRow(grant) }
            }.padding(4)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            let name = store.agents.first { $0.id == agent }?.name ?? "助手"
            Label(name + " · 执行设置", systemImage: "lock.shield").font(.title2.bold())
            Text("设置适用于此助手的所有工作目录。保存后会清除此助手的全部临时授权。").foregroundStyle(.secondary)
            if let value {
                settings(value)
            } else if busy { ProgressView() }
            if let issue { Text(issue).foregroundStyle(.red) }
            HStack {
                Spacer()
                Button("关闭") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("保存执行设置") { Task { await save() } }
                    .disabled(value == nil).keyboardShortcut(.defaultAction)
            }
        }.padding(20).frame(width: 560, height: 500).disabled(busy).task { await load() }
    }

    private func load() async {
        busy = true
        defer { busy = false }
        do {
            let access: ExecutionSettings = try await store.api.read(path)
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
            dismiss()
        } catch { issue = error.localizedDescription }
    }
}

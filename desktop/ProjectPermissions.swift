import SwiftUI

struct ProjectPermissions: View {
    let project: Project
    let agent: Int
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var value: ProjectAccess?
    @LocalState private var commands = ""
    @LocalState private var execution = ""
    @LocalState private var transfer = ""
    @LocalState private var busy = false
    @LocalState private var issue: String?
    private var path: String { "projects/\(project.id)/agents/\(agent)/permissions" }
    private func flag(_ key: WritableKeyPath<ProjectAccess.Rules, Bool>) -> Binding<Bool> {
        Binding(get: { value?.rules[keyPath: key] ?? false }, set: { value?.rules[keyPath: key] = $0 })
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(project.name + " · 项目权限", systemImage: "lock.shield").font(.title2.bold())
            Text("与全局权限同时允许才生效。保存本页会清除现有临时授权。").foregroundStyle(.secondary)
            if let value {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        HStack {
                            Toggle("读取", isOn: flag(\.read_file))
                            Toggle("写入", isOn: flag(\.write_file))
                            Toggle("命令", isOn: flag(\.run_command))
                            Toggle("委派", isOn: flag(\.delegate_task))
                            Toggle("记忆", isOn: flag(\.memory_update))
                            Toggle("MCP", isOn: flag(\.mcp))
                            Toggle("回声", isOn: flag(\.echo))
                        }
                        Divider()
                        Toggle("所有本地命令都在隔离环境中执行", isOn: flag(\.sandbox))
                        Toggle("协作时允许子助手申请隔离命令", isOn: flag(\.child_commands))
                        Toggle("协作时允许子助手使用自身已授权的 MCP", isOn: flag(\.child_mcp))
                        Text("两个参与方均需在此项目开启。外部 MCP 有独立的访问范围。").font(.caption)
                        Text("前台命令执行环境").font(.headline)
                        TextField("留空使用本机，或 docker:镜像、vm:实例、ssh:主机别名",text:$execution)
                        if !execution.isEmpty {
                            Text("外部执行需要每次确认。仅传输下列文件，每行一个相对路径。SSH 或 Multipass 目标应为可信的独立 Linux 环境，可能具备网络权限。").font(.caption)
                            TextEditor(text:$transfer).frame(height:72)
                        }
                        Text("自动允许的完整命令").font(.headline)
                        Text("每行一条，严格匹配。列表中的命令仅隔离运行，同一项目的其他目录也适用。").font(.caption)
                        TextEditor(text: $commands).font(.system(size: 13, design: .monospaced)).frame(height: 94)
                            .overlay(RoundedRectangle(cornerRadius: 6).stroke(.secondary.opacity(0.25)))
                        Divider()
                        Text("临时授权 · \(value.grants.count)").font(.headline)
                        ForEach(value.grants) { grant in
                            HStack {
                                VStack(alignment: .leading) {
                                    Text(verbatim: grant.command).font(.body.monospaced()).textSelection(.enabled)
                                    let label = ["task":"任务","session":"会话","project":"项目"][grant.scope] ?? grant.scope
                                    Text(label + " · " + (grant.isolated ? "隔离" : "宿主") + " · " +
                                         Date(timeIntervalSince1970: Double(grant.expires_at)).formatted() + " 到期")
                                        .font(.caption)
                                }
                                Spacer()
                                Button("撤销") { Task { await revoke(grant.id) } }
                            }
                        }
                    }.padding(4)
                }
            } else if busy { ProgressView() }
            if let issue { Text(issue).foregroundStyle(.red) }
            HStack {
                Spacer()
                Button("关闭") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("保存项目权限") { Task { await save() } }
                    .disabled(value == nil).keyboardShortcut(.defaultAction)
            }
        }.padding(20).frame(width: 560, height: 500).disabled(busy).task {
            busy = true
            defer { busy = false }
            do {
                value = try await store.api.read(path)
                execution = value?.rules.execution ?? ""
                transfer = value?.rules.transfer.joined(separator:"\n") ?? ""
                commands = value?.rules.allow_commands.joined(separator: "\n") ?? ""
            } catch { issue = error.localizedDescription }
        }
    }
    private func revoke(_ id: Int) async {
        busy = true
        defer { busy = false }
        do {
            _ = try await store.api.request(path + "/\(id)", "DELETE")
            var fresh: ProjectAccess = try await store.api.read(path)
            if let rules = value?.rules { fresh.rules = rules }
            value = fresh
        } catch { issue = error.localizedDescription }
    }
    private func save() async {
        guard var rules = value?.rules else { return }
        rules.execution=execution
        rules.transfer=execution.isEmpty ? [] : transfer.split(separator:"\n").map(String.init)
        rules.allow_commands = commands.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        busy = true
        defer { busy = false }
        do {
            let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(rules)) as? [String: Any]
            _ = try await store.api.request(path, "PUT", body)
            await store.refreshReceiver()
            dismiss()
        } catch { issue = error.localizedDescription }
    }
}

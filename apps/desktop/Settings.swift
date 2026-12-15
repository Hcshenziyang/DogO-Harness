import SwiftUI

struct SettingsPanel: View {
    let item: Sheet
    var target: Int?
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var name = ""
    @LocalState private var managingModels = false
    @LocalState private var choices = [ModelChoice]()
    @LocalState private var root = ""
    @LocalState private var servers = [Server]()
    @LocalState private var remote = false
    @LocalState private var endpoint = ""
    @LocalState private var editing: Server?
    @LocalState private var removal: Server?
    @LocalState private var remember = false
    @LocalState private var arguments = ""
    @LocalState private var extraValues = ""
    @LocalState private var directory = ""
    @LocalState private var parallel = false
    @LocalState private var callLimit = 8
    @LocalState private var recover = false
    @LocalState private var health = ""
    @LocalState private var busy = false
    @LocalState private var error: String?
    @LocalState private var accountTask: Task<Void, Never>?
    @LocalState private var accountStatus = ""
    private var agentPath: String { "agents/\(target ?? store.receiver?.id ?? store.agent)" }
    private var serverPath: String { agentPath + "/mcp/servers" }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            if item == .project { Text(item.rawValue).font(.title2.bold()) }
            Form {
                switch item {
                case .project:
                    TextField("项目名称", text: $name)
                    HStack {
                        TextField("工作目录", text: $root, prompt: Text("可选"))
                        Button("选择…") {
                            let picker = NSOpenPanel()
                            picker.canChooseDirectories = true
                            picker.canChooseFiles = false
                            if picker.runModal() == .OK, let folder = picker.url {
                                root = folder.path
                                if name.isEmpty { name = folder.lastPathComponent }
                            }
                        }
                    }
                    Text("具备文件权限的助手可以在该目录内读写文件。").foregroundStyle(.secondary)
                case .settings: EmptyView()
                case .models:
                    Button("管理 API、Grok 登录和用量") { managingModels = true }
                        .sheet(isPresented: $managingModels, onDismiss: { run { try await loadModels() } }) { ProviderManager() }
                    ScrollView {
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(choices) { choice in
                                HStack {
                                    Image(systemName:choice.id.hasPrefix("cli/") ? "terminal" : "cube").foregroundStyle(Color.clay)
                                    Text(choice.label).lineLimit(1)
                                    Spacer()
                                    Text(choice.id).font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(1)
                                }.padding(9)
                                Divider()
                            }
                        }.background(.white, in: RoundedRectangle(cornerRadius: 9))
                    }.frame(maxHeight: 200)
                    if choices.isEmpty { Text("尚无已配置模型") }
                    HStack {
                        Button(subscriptions == 0 ? "使用 ChatGPT 登录" : "重新登录 ChatGPT") { authorize(true) }
                        if subscriptions > 0 {
                            Button("断开 ChatGPT 订阅") { authorize(false) }
                            Text("已连接 · \(subscriptions) 个模型").foregroundStyle(.secondary)
                        }
                    }
                    Button("显示 API 配置文件…") {
                        let file = store.service.root.appendingPathComponent(".env")
                        NSWorkspace.shared.activateFileViewerSelecting([FileManager.default.fileExists(atPath: file.path) ? file : store.service.root])
                    }
                    Text("面板保存的连接即时生效。手工修改 .env 后请重启 DogO。")
                        .font(.callout).foregroundStyle(.secondary)
                case .mcp:
                    ScrollView { VStack(alignment: .leading, spacing: 12) { connections }.padding(2) }
                }
            }.textFieldStyle(.roundedBorder).disabled(busy)
            if !accountStatus.isEmpty {
                HStack {
                    Text(accountStatus).foregroundStyle(.secondary)
                    if accountTask != nil { Button("取消等待") { cancelAccount() } }
                }
            }
            if let error {
                ScrollView { Text(error).foregroundStyle(.red).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }
                    .frame(height: 54)
            }
            HStack {
                if busy { ProgressView().controlSize(.small) }
                Spacer()
                if item == .project { Button("取消") { dismiss() }.keyboardShortcut(.cancelAction) }
                if item != .mcp && item != .models {
                    Button("保存") { run { try await save(); dismiss() } }
                        .keyboardShortcut(.defaultAction)
                }
            }.disabled(busy && item != .models)
        }.padding(item == .project ? 26 : 0).frame(width: item == .project ? 510 : nil).interactiveDismissDisabled(busy && item != .models)
            .onDisappear { cancelAccount() }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in cancelAccount() }
            .onAppear { run { try await load() } }
            .alert("移除 MCP 服务？", isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }), presenting: removal) { server in
                Button("取消", role: .cancel) {}
                Button("移除", role: .destructive) {
                    run {
                        let result: Servers = try await store.api.read(serverPath + "/\(server.id)", "DELETE")
                        servers = result.servers
                        if editing?.id == server.id { clearForm() }
                        do { try MCPProfile.forget(server.profile_key) }
                        catch { self.error = "服务已移除，但未能清除钥匙串配置。" + error.localizedDescription }
                    }
                }
            } message: { server in
                Text("将断开 \(server.name)，移除此助手的授权并清除该服务保存的钥匙串配置。")
            }
    }

    private var connections: some View {
        VStack(alignment: .leading) {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if servers.isEmpty { Text("当前助手尚未绑定服务").foregroundStyle(.secondary) }
                    ForEach(servers) { server in
                        HStack {
                            Text(server.name).bold()
                            Spacer()
                            if server.connected {
                                Button("检查") { run {
                                    struct Health: Decodable { let count: Int, latency_ms: Int, changed: Bool }
                                    let probe: Health = try await store.api.read(serverPath + "/\(server.id)/health", "POST")
                                    health = "\(server.name) · \(probe.latency_ms) ms · \(probe.count) 个工具" + (probe.changed ? " · 清单有变，请重连" : " · 正常")
                                } }
                                Button("断开") { mutate("/\(server.id)/disconnect", "POST") }
                            } else {
                                Button("重连") { reconnect(server) }
                            }
                            Button("配置") { configure(server) }
                            Menu {
                                Button("忘记钥匙串配置") { run { try MCPProfile.forget(server.profile_key) } }
                                Button("移除服务…", role: .destructive) { removal = server }
                            } label: { Image(systemName: "ellipsis.circle") }

                        }
                        ForEach(server.tools + server.unavailable_tools, id: \.self) { tool in
                            Toggle(tool, isOn: Binding(get: { server.enabled_tools.contains(tool) || server.unavailable_tools.contains(tool) },
                                set: { mutate("/\(server.id)/tools", "PATCH", ["revision": server.revision, "tools": [tool: $0]]) }))
                        }
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.frame(height: 180)
            Divider()
            if !health.isEmpty { Text(health).font(.caption) }
            Text(editing.map { "配置 " + $0.name } ?? "添加服务").font(.headline)
            Picker("连接方式", selection: $remote) { Text("本地进程").tag(false); Text("HTTP").tag(true) }
            TextField("服务名称", text: $name).disabled(editing != nil)
            TextField(remote ? "服务地址" : "启动命令", text: $endpoint)
            if !remote { TextField("每行一个参数", text: $arguments, axis: .vertical).lineLimit(2...4) }
            DisclosureGroup("高级连接配置") {
                if !remote { TextField("工作目录", text: $directory) }
                SecureField(remote ? "请求头（JSON 对象）" : "环境变量（JSON 对象）", text: $extraValues)
                Toggle("允许服务工具并行", isOn: $parallel)
                Stepper("跨会话并发上限 \(callLimit)", value: $callLimit, in: 1...64)
                Toggle("意外断开后在下次请求前重连", isOn: $recover)
            }
            Toggle("在钥匙串中记住连接配置", isOn: $remember)
            if editing != nil { Button("取消编辑") { clearForm() } }
            Button("连接") {
                run {
                    var body: [String: Any] = ["type": remote ? "http" : "stdio",
                                               "supports_parallel_tool_calls": parallel, "max_concurrency": callLimit, "auto_reconnect": recover]
                    let values: [String: String]
                    if extraValues.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { values = [:] }
                    else { values = try JSONDecoder().decode([String: String].self, from: Data(extraValues.utf8)) }
                    if remote {
                        body["url"] = endpoint
                        body["headers"] = values
                    } else {
                        body["command"] = endpoint
                        body["args"] = arguments.split(separator: "\n").map(String.init)
                        body["env"] = values
                        if !directory.isEmpty { body["cwd"] = directory }
                    }
                    var input = body
                    if editing == nil { input["name"] = name }
                    let path = editing.map { serverPath + "/\($0.id)" } ?? serverPath
                    let fresh = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
                    let previous = editing?.profile_key
                    let endpointPath = serverPath
                    if remember { try MCPProfile.save(body, id: fresh) }
                    input["profile_key"] = fresh
                    if let editing { input["expected_revision"] = editing.revision }
                    do {
                        let reply: Servers = try await store.api.read(path, editing == nil ? "POST" : "PUT", input)
                        servers = reply.servers
                    } catch {
                        // A lost response is ambiguous. Only remove the staged credential after rereading the binding.
                        if let check: Servers = try? await store.api.read(endpointPath) {
                            servers = check.servers
                            if !servers.contains(where: { $0.profile_key == fresh }) {
                                if remember { try MCPProfile.forget(fresh) }
                                throw error
                            }
                        } else { throw error }
                    }
                    guard servers.contains(where: { $0.profile_key == fresh && $0.name == name }) else {
                        throw Problem(error: "无法确认已保存的服务版本，请重新载入")
                    }
                    clearForm()
                    if let previous {
                        do { try MCPProfile.forget(previous) }
                        catch { self.error = "新配置已经生效，旧钥匙串记录未清理。" + error.localizedDescription }
                    }
                }
            }.disabled(name.isEmpty || endpoint.isEmpty)
        }
    }

    private func configure(_ server: Server) {
        clearForm()
        editing = server
        name = server.name
        remote = server.type == "http"
        callLimit = server.max_concurrency ?? 8
        recover = server.auto_reconnect ?? false
        do {
            guard let config = try MCPProfile.read(server.profile_key) else { return }
            remember = true
            remote = config["type"] as? String == "http"
            endpoint = config[remote ? "url" : "command"] as? String ?? ""
            arguments = (config["args"] as? [String] ?? []).joined(separator: "\n")
            directory = config["cwd"] as? String ?? ""
            callLimit = config["max_concurrency"] as? Int ?? 8
            recover = config["auto_reconnect"] as? Bool ?? false
            parallel = config["supports_parallel_tool_calls"] as? Bool ?? false
            if let values = config[remote ? "headers" : "env"] as? [String: String], !values.isEmpty {
                extraValues = String(decoding: try JSONEncoder().encode(values), as: UTF8.self)
            }
        } catch { self.error = error.localizedDescription }
    }

    private func clearForm() {
        name = ""; endpoint = ""; arguments = ""; remember = false; editing = nil
        directory = ""; extraValues = ""; parallel = false; remote = false; callLimit = 8; recover = false
    }

    private func reconnect(_ server: Server) {
        run {
            if server.can_reconnect {
                let reply: Servers = try await store.api.read(serverPath + "/\(server.id)/reconnect", "POST")
                servers = reply.servers
            } else if var config = try MCPProfile.read(server.profile_key) {
                config["expected_revision"] = server.revision
                let reply: Servers = try await store.api.read(serverPath + "/\(server.id)", "PUT", config)
                servers = reply.servers
            } else {
                configure(server)
            }
        }
    }

    func mutate(_ path: String, _ method: String, _ body: [String: Any]? = nil) {
        run {
            let result: Servers = try await store.api.read(serverPath + path, method, body)
            servers = result.servers
            if path.isEmpty { name = ""; endpoint = ""; arguments = "" }
        }
    }

    func run(_ operation: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        busy = true
        error = nil
        Task { @MainActor in
            defer { busy = false }
            do { try await operation() } catch { self.error = error.localizedDescription }
        }
    }

    private var subscriptions: Int { choices.filter { $0.id.hasPrefix("chatgpt/") }.count }

    private func cancelAccount() {
        guard let task = accountTask else { return }
        task.cancel()
        store.service.cancelAccount()
    }

    private func authorize(_ login: Bool) {
        guard !busy else { return }
        busy = true
        error = nil
        accountStatus = login ? "请在浏览器确认授权，随后会自动读取模型。最多等待授权 5 分钟。" : "正在断开订阅…"
        accountTask = Task { @MainActor in
            defer { busy = false; accountTask = nil }
            do {
                try await store.service.chatGPTAccount(login ? "--login-chatgpt" : "--logout-chatgpt")
                try Task.checkCancellation()
                accountStatus = "正在刷新模型列表…"
                if !store.online { await store.connect() }
                try await loadModels()
                try Task.checkCancellation()
                accountStatus = login ? "已读取 \(subscriptions) 个 ChatGPT 模型。" : "已断开 ChatGPT 订阅。"
            } catch {
                accountStatus = Task.isCancelled ? "已取消等待。" : ""
                if !Task.isCancelled {
                    // 本地断开可能成功而远端撤销失败，仍需同步实际列表。
                    if !login && store.online { try? await loadModels() }
                    self.error = error.localizedDescription
                }
            }
        }
    }

    private func loadModels() async throws {
        let catalog: ModelChoices = try await store.api.read("models")
        choices = catalog.models
        store.models = choices
        error = catalog.warning
    }

    func load() async throws {
        switch item {
        case .models:
            if store.online { try await loadModels() }
        case .mcp:
            let result: Servers = try await store.api.read(serverPath)
            servers = result.servers
        case .settings, .project: break
        }
    }

    func save() async throws {
        switch item {
        case .project:
            var body = ["name": name]
            if !root.isEmpty { body["workspace_root"] = root }
            let folder: Project = try await store.api.read("projects", "POST", body)
            store.projects.append(folder)
            store.select(nil, project: folder.id)
        case .settings, .mcp, .models: break
        }
    }
}

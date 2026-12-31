import SwiftUI

struct NewProjectSheet: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var name = ""
    @LocalState private var root = ""
    @LocalState private var busy = false
    @LocalState private var error: String?
    var onCreated: ((Project) -> Void)? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("新建项目").font(.title2.bold())
            VStack(alignment: .leading, spacing: 10) {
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
                Text("授权后，DogO 可读写该目录中的文件。")
                    .font(.caption)
                    .foregroundStyle(Color.inkSecondary)
            }
            .textFieldStyle(.roundedBorder)
            .disabled(busy)

            if let error {
                Text(error).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled)
            }

            HStack {
                if busy { ProgressView().controlSize(.small) }
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                    .buttonStyle(SoftPillStyle())
                Button("保存") {
                    guard !busy else { return }
                    busy = true
                    Task {
                        defer { busy = false }
                        do {
                            var body = ["name": name]
                            if !root.isEmpty { body["workspace_root"] = root }
                            let folder: Project = try await store.api.read("projects", "POST", body)
                            store.projects.append(folder)
                            onCreated?(folder)
                            store.select(nil, project: folder.id)
                            dismiss()
                        } catch { self.error = error.localizedDescription }
                    }
                }
                .buttonStyle(PrimaryPillStyle())
                .keyboardShortcut(.defaultAction)
                .disabled(busy || name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(24)
        .frame(width: 480)
        .background(Color.paper)
        .interactiveDismissDisabled(busy)
    }
}

/// 项目入口已经选定目标。若项目已移除，不能擅自改为另一个项目。
struct ProjectSettingsSheet: View {
    let projectID: Int
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var edited = false
    @LocalState private var discard: DiscardRequest?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Label("项目设置", systemImage: "folder.badge.gearshape")
                    .font(.title2.bold())
                if edited { StatusPill(text: "未保存", tint: .clay) }
                Spacer()
                Button("完成") { $discard.check(edited) { dismiss() } }
                    .buttonStyle(SoftPillStyle()).keyboardShortcut(.cancelAction)
            }
            Divider().overlay(Color.hairline)
            if let project = store.projects.first(where: { $0.id == projectID }) {
                ScrollView {
                    ProjectSettingsView(project: project).padding(2)
                }
            } else {
                ContentUnavailableView("项目不可用", systemImage: "folder.badge.questionmark")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(22)
        .frame(width: min(700, (NSScreen.main?.visibleFrame.width ?? 900) - 60),
               height: min(490, (NSScreen.main?.visibleFrame.height ?? 760) - 70))
        .background(Color.paper).foregroundStyle(Color.ink).tint(Color.clay)
        .onPreferenceChange(EditedForm.self) { edited = $0 }
        .interactiveDismissDisabled(edited || store.managingData)
        .disabled(store.managingData)
        .confirmDiscard($discard)
    }
}

struct ProjectSettingsView: View {
    let project: Project
    @EnvironmentObject private var store: Workspace
    @LocalState private var name = ""
    @LocalState private var spaces = [FileWorkspace]()
    @LocalState private var defaultSpace: Int?
    @LocalState private var priority: Int?
    @LocalState private var showPriority = false
    @LocalState private var busy = false
    @LocalState private var issue: String?

    private var trimmedName: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var renamed: Bool { !trimmedName.isEmpty && trimmedName != project.name }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            SurfaceCard {
                HStack(spacing: 12) {
                    Text("项目名称").font(.headline).fixedSize()
                    TextField("项目名称", text: $name).textFieldStyle(.plain)
                        .padding(8)
                        .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 7))
                        .disabled(busy)
                        .onSubmit { if renamed && !busy { Task { await rename() } } }
                    Button("保存") { Task { await rename() } }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .keyboardShortcut("s", modifiers: .command)
                        .disabled(busy || !renamed)
                }
            }

            SurfaceCard {
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Text("工作目录").font(.headline)
                        if !spaces.isEmpty {
                            Text("\(spaces.count)").foregroundStyle(Color.inkSecondary).font(.callout)
                        }
                        Spacer()
                        Button("关联目录…", systemImage: "folder.badge.plus") { attach() }
                            .buttonStyle(SoftPillStyle(tint: .clay))
                            .disabled(busy || store.sending)
                    }
                    if spaces.isEmpty {
                        Text("未关联目录").font(.callout).foregroundStyle(Color.inkSecondary)
                    } else {
                        Text("默认目录只用于新会话。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                        VStack(alignment: .leading, spacing: 0) {
                            ForEach(spaces) { space in
                                if space.id != spaces.first?.id { Divider().padding(.leading, 28) }
                                spaceRow(space)
                            }
                        }
                    }
                }
            }

            RowDisclosure(expanded: $showPriority) {
                Text("高级设置").font(.callout.weight(.medium))
            } content: {
                SurfaceCard {
                    HStack(spacing: 14) {
                        SectionHeading(title: "模型请求优先级", subtitle: "数值越大，模型请求越优先。")
                        Spacer()
                        Picker("模型请求优先级", selection: Binding(
                            get: { priority ?? 2 },
                            set: { savePriority($0) }
                        )) {
                            ForEach(0...5, id: \.self) { value in Text(String(value)).tag(value) }
                        }
                        .labelsHidden().pickerStyle(.segmented).frame(width: 192)
                        .disabled(busy || priority == nil)
                    }
                }
                .padding(.top, 10)
            }
            .padding(.horizontal, 3)

            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger)
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
            }

            if busy {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text("正在更新…")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .preference(key: EditedForm.self, value: renamed)
        .task(id: project.id) {
            name = project.name
            await reload()
            do {
                let priorities: [String: Int] = try await store.api.read("tasks/priorities")
                priority = priorities[String(project.id)] ?? 2
            } catch { issue = error.localizedDescription }
        }
    }

    private func savePriority(_ value: Int) {
        guard !busy, priority != value, let previous = priority else { return }
        busy = true
        priority = value
        issue = nil
        Task {
            defer { busy = false }
            do {
                _ = try await store.api.request("tasks", "PUT", ["project": project.id, "priority": value])
            } catch {
                priority = previous
                issue = error.localizedDescription
            }
        }
    }

    private func spaceRow(_ space: FileWorkspace) -> some View {
        let isDefault = space.id == defaultSpace
        let url = URL(fileURLWithPath: space.root)
        return HStack(spacing: 10) {
            Image(systemName: isDefault ? "folder.fill" : "folder")
                .font(.system(size: 13))
                .foregroundStyle(isDefault ? Color.ink : Color.inkSecondary)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(url.lastPathComponent).font(.callout.weight(.medium)).lineLimit(1)
                Text(space.root).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary)
                    .lineLimit(1).truncationMode(.middle)
            }
            Spacer(minLength: 8)
            if isDefault {
                StatusPill(text: "默认", tint: .clay, icon: "checkmark")
            } else {
                Button("设为默认") { Task { await makeDefault(space) } }
                    .buttonStyle(SoftPillStyle())
                    .disabled(busy || store.sending)
            }
            Button { Task { await detach(space) } } label: {
                Image(systemName: "minus.circle")
            }
            .buttonStyle(ToolbarIconStyle())
            .disabled(busy || store.sending)
            .help("解除关联，不删除文件")
            .accessibilityLabel("解除关联 " + space.root)
        }
        .padding(.vertical, 10)
        .help(space.root)
    }

    private func reload() async {
        issue = nil
        do {
            let result: ProjectSpaces = try await store.api.read("projects/\(project.id)/workspaces")
            spaces = result.workspaces
            defaultSpace = result.default_workspace_id
            if store.project == project.id { await store.refreshSpaces() }
        } catch { issue = error.localizedDescription }
    }

    private func rename() async {
        busy = true
        defer { busy = false }
        if await store.renameProject(project.id, to: trimmedName) {
            issue = nil
        } else {
            issue = store.issue ?? "名称未保存"
        }
    }

    private func attach() {
        let picker = NSOpenPanel()
        picker.canChooseDirectories = true
        picker.canChooseFiles = false
        picker.prompt = "关联"
        picker.message = "关联后可以在会话里选择该目录作为工作目录。"
        guard picker.runModal() == .OK, let url = picker.url else { return }
        busy = true
        Task {
            defer { busy = false }
            do {
                let _: FileWorkspace = try await store.api.read(
                    "projects/\(project.id)/workspaces", "POST", ["root": url.path]
                )
                issue = nil
                await reload()
            } catch { issue = error.localizedDescription }
        }
    }

    private func makeDefault(_ space: FileWorkspace) async {
        busy = true
        defer { busy = false }
        if await store.setDefaultWorkspace(project.id, root: space.root) {
            issue = nil
            await reload()
        } else {
            issue = store.issue ?? "默认目录未保存"
        }
    }

    private func detach(_ space: FileWorkspace) async {
        busy = true
        defer { busy = false }
        do {
            _ = try await store.api.request("projects/\(project.id)/workspaces/\(space.id)", "DELETE")
            issue = nil
            await reload()
        } catch { issue = error.localizedDescription }
    }
}

struct MCPSettingsView: View {
    let agent: Int
    @EnvironmentObject private var store: Workspace

    @LocalState private var servers = [Server]()
    @LocalState private var selectedServerID: Int?
    @LocalState private var formOpen = false
    @LocalState private var editing: Server?
    @LocalState private var removal: Server?

    @LocalState private var name = ""
    @LocalState private var remote = false
    @LocalState private var endpoint = ""
    @LocalState private var arguments = ""
    @LocalState private var directory = ""
    @LocalState private var extraValues = ""
    @LocalState private var parallel = false
    @LocalState private var callLimit = 8
    @LocalState private var recover = false
    @LocalState private var remember = false
    @LocalState private var health = ""
    @LocalState private var busy = false
    @LocalState private var error: String?
    @LocalState private var advanced = false

    private struct Form: Equatable {
        var name = "", endpoint = "", arguments = "", directory = "", extraValues = ""
        var remote = false, parallel = false, recover = false, remember = false
        var callLimit = 8
    }
    @LocalState private var original = Form()
    @LocalState private var discard: DiscardRequest?
    private var form: Form {
        Form(name: name, endpoint: endpoint, arguments: arguments, directory: directory, extraValues: extraValues,
             remote: remote, parallel: parallel, recover: recover, remember: remember, callLimit: callLimit)
    }
    private var edited: Bool { formOpen && form != original }

    private var serverPath: String { "agents/\(agent)/mcp/servers" }
    private var selectedServer: Server? { servers.first { $0.id == selectedServerID } }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 0) {
                serverListPane
                    .frame(width: 224)
                    .background(Color.surfaceMuted)
                Divider().overlay(Color.hairline)
                detailPane
                    .padding(16)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            }
            .background(Color.surface, in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.hairline, lineWidth: 1))
            .clipShape(RoundedRectangle(cornerRadius: 12))

            if let error {
                Text(error).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled).lineLimit(3)
            }
        }
        .disabled(busy)
        .preference(key: EditedForm.self, value: edited)
        .confirmDiscard($discard)
        .task(id: agent) {
            run {
                let result: Servers = try await store.api.read(serverPath)
                servers = result.servers
                selectedServerID = servers.first?.id
                formOpen = servers.isEmpty
            }
        }
        .alert("移除 MCP 服务？", isPresented: Binding(get: { removal != nil }, set: { if !$0 { removal = nil } }), presenting: removal) { server in
            Button("取消", role: .cancel) {}
            Button("移除", role: .destructive) {
                run {
                    let result: Servers = try await store.api.read(serverPath + "/\(server.id)", "DELETE")
                    servers = result.servers
                    if selectedServerID == server.id { selectedServerID = servers.first?.id }
                    if editing?.id == server.id { clearForm(); formOpen = servers.isEmpty }
                    do { try MCPProfile.forget(server.profile_key) }
                    catch { self.error = "服务已移除，但未能清除钥匙串配置。" + error.localizedDescription }
                }
            }
        } message: { server in
            Text("将断开 \(server.name)，移除授权并清除该服务保存的钥匙串配置。")
        }
    }

    private var serverListPane: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                guard !formOpen || editing != nil else { return }
                $discard.check(edited) {
                    clearForm()
                    formOpen = true
                }
            } label: {
                Label("添加服务", systemImage: "plus")
                    .font(.callout.weight(.medium))
            }
            .buttonStyle(RailButton(selected: formOpen && editing == nil, accent: true, compact: true))

            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    if servers.isEmpty {
                        Text("尚未绑定服务")
                            .font(.callout)
                            .foregroundStyle(Color.inkSecondary)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 6)
                    }
                    ForEach(servers) { server in
                        Button {
                            $discard.check(edited) {
                                selectedServerID = server.id
                                clearForm()
                                formOpen = false
                                health = ""
                            }
                        } label: {
                            HStack(spacing: 8) {
                                Circle()
                                    .fill(server.connected ? Color.statusSuccess : Color.inkSecondary.opacity(0.4))
                                    .frame(width: 7, height: 7)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text(server.name).fontWeight(.medium).lineLimit(1)
                                    Text("\(server.type) · \(server.enabled_tools.count)/\(server.tools.count) 工具")
                                        .font(.caption2)
                                        .foregroundStyle(Color.inkSecondary)
                                }
                                Spacer()
                            }
                        }
                        .buttonStyle(RailButton(selected: !formOpen && selectedServerID == server.id, accent: true))
                    }
                }
            }
        }
        .padding(10)
    }

    @ViewBuilder private var detailPane: some View {
        if formOpen {
            ScrollView {
                connectionForm
                    .textFieldStyle(.roundedBorder)
                    .padding(2)
            }
        } else if let server = selectedServer {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    HStack(spacing: 8) {
                        Text(server.name).font(.title3.bold())
                        StatusPill(
                            text: server.connected ? "已连接" : "已断开",
                            tint: server.connected ? .statusSuccess : .inkSecondary
                        )
                        StatusPill(text: server.type.uppercased(), tint: .inkSecondary)
                        Spacer()
                        if server.connected {
                            Button("检查") {
                                run {
                                    struct Health: Decodable { let count: Int, latency_ms: Int, changed: Bool }
                                    let probe: Health = try await store.api.read(serverPath + "/\(server.id)/health", "POST")
                                    health = "\(probe.latency_ms) ms · \(probe.count) 个工具" + (probe.changed ? " · 清单有变，请重连" : " · 正常")
                                }
                            }
                            Button("断开") { mutate("/\(server.id)/disconnect", "POST") }
                        } else {
                            Button("重连") { reconnect(server) }
                        }
                        Button("配置") { configure(server) }
                        Menu {
                            Button("忘记钥匙串配置") { run { try MCPProfile.forget(server.profile_key) } }
                            Button("移除服务…", role: .destructive) { removal = server }
                        } label: { Image(systemName: "ellipsis.circle").frame(width: 24, height: 24).contentShape(Rectangle()) }
                    }

                    if !health.isEmpty {
                        StatusPill(text: health, tint: .statusInfo, icon: "waveform.path.ecg")
                    }

                    Divider().overlay(Color.hairline)

                    let allTools = server.tools + server.unavailable_tools
                    HStack {
                        SectionHeading(title: "工具授权")
                        Spacer()
                        Text("已启用 \(server.enabled_tools.count) / \(server.tools.count)")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                    if allTools.isEmpty {
                        Text("此服务尚未公布工具。")
                            .font(.callout).foregroundStyle(Color.inkSecondary)
                    } else {
                        VStack(alignment: .leading, spacing: 8) {
                            ForEach(allTools, id: \.self) { tool in
                                Toggle(tool, isOn: Binding(
                                    get: { server.enabled_tools.contains(tool) || server.unavailable_tools.contains(tool) },
                                    set: { mutate("/\(server.id)/tools", "PATCH", ["revision": server.revision, "tools": [tool: $0]]) }
                                ))
                            }
                        }
                    }
                }
            }
        } else {
            ContentUnavailableView("选择服务或点击添加", systemImage: "puzzlepiece.extension")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var connectionForm: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(editing.map { "配置 " + $0.name } ?? "添加服务").font(.headline)
                Spacer()
                if !servers.isEmpty {
                    Button("返回详情") { $discard.check(edited) { clearForm(); formOpen = false } }
                        .buttonStyle(SoftPillStyle())
                }
            }
            Picker("连接方式", selection: $remote) {
                Text("本地进程").tag(false)
                Text("HTTP").tag(true)
            }.pickerStyle(.segmented)
            TextField("服务名称", text: $name).disabled(editing != nil)
            TextField(remote ? "服务地址" : "启动命令", text: $endpoint)
            if !remote {
                TextField("每行一个参数", text: $arguments, axis: .vertical).lineLimit(2...4)
            }
            RowDisclosure(expanded: $advanced) {
                Text("高级连接配置")
            } content: {
                VStack(alignment: .leading, spacing: 8) {
                    if !remote { TextField("工作目录", text: $directory) }
                    SecureField(remote ? "请求头（JSON 对象）" : "环境变量（JSON 对象）", text: $extraValues)
                    Toggle("允许服务工具并行", isOn: $parallel)
                    Stepper("跨会话并发上限 \(callLimit)", value: $callLimit, in: 1...64)
                    Toggle("意外断开后在下次请求前重连", isOn: $recover)
                }.padding(.top, 6)
            }
            Toggle("在钥匙串中记住连接配置", isOn: $remember)
            HStack {
                Spacer()
                Button("连接") { submitForm() }
                    .buttonStyle(PrimaryPillStyle())
                    .disabled(name.isEmpty || endpoint.isEmpty)
            }
        }
    }

    private func submitForm() {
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
                if let check: Servers = try? await store.api.read(endpointPath) {
                    servers = check.servers
                    if !servers.contains(where: { $0.profile_key == fresh }) {
                        if remember { try MCPProfile.forget(fresh) }
                        throw error
                    }
                } else { throw error }
            }
            guard let matched = servers.first(where: { $0.profile_key == fresh && $0.name == name }) else {
                throw Problem(error: "无法确认已保存的服务版本，请重新载入")
            }
            selectedServerID = matched.id
            clearForm()
            formOpen = false
            if let previous {
                do { try MCPProfile.forget(previous) }
                catch { self.error = "连接已更新，但未能移除旧的钥匙串记录。" + error.localizedDescription }
            }
        }
    }

    private func configure(_ server: Server) {
        defer { original = form }
        clearForm()
        editing = server
        formOpen = true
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
        original = Form()
        name = ""; endpoint = ""; arguments = ""; remember = false; editing = nil
        directory = ""; extraValues = ""; parallel = false; remote = false; callLimit = 8; recover = false
        advanced = false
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

    private func mutate(_ path: String, _ method: String, _ body: [String: Any]? = nil) {
        run {
            let result: Servers = try await store.api.read(serverPath + path, method, body)
            servers = result.servers
        }
    }

    private func run(_ operation: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        busy = true
        error = nil
        Task { @MainActor in
            defer { busy = false }
            do { try await operation() } catch { self.error = error.localizedDescription }
        }
    }
}

import SwiftUI

private struct SourceTile: View {
    let source: ModelSource
    let active: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Image(systemName: source.icon)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(active ? Color.clay : source.stateTint)
                Text(source.name).font(.callout.weight(.semibold)).lineLimit(1)
                Spacer(minLength: 0)
                Circle().fill(source.stateTint).frame(width: 7, height: 7)
            }
            Text(source.stateLabel).font(.caption.weight(.medium)).foregroundStyle(source.stateTint)
            Text(source.models.isEmpty ? source.detail : "\(source.models.count) 个可用模型")
                .font(.caption2)
                .foregroundStyle(Color.inkSecondary)
                .lineLimit(1)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(active ? Color.claySoft : Color.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(
            RoundedRectangle(cornerRadius: 10)
                .stroke(active ? Color.clayBorder : Color.hairline, lineWidth: 1)
        )
        .contentShape(RoundedRectangle(cornerRadius: 10))
    }
}

private extension ModelSource {
    var icon: String {
        switch kind {
        case "subscription": "sparkles"
        case "local": "desktopcomputer"
        case "cli": "terminal"
        default: "server.rack"
        }
    }
    var stateTint: Color {
        switch state {
        case "loaded": .statusSuccess
        case "idle": .statusWarning
        default: .inkSecondary
        }
    }
    var stateIcon: String {
        switch state {
        case "loaded": "checkmark"
        case "idle": "exclamationmark"
        default: "circle"
        }
    }
    var stateLabel: String {
        switch state {
        case "loaded": "已载入 \(exposed)/\(models.count)"
        case "idle": "已连接 · 未披露模型"
        default: "未连接"
        }
    }
}

private struct Provider: Codable, Identifiable, Equatable {
    var id: String { name }
    var name = "", url = "", models = [String](), fallback = ""
    var input_price: Double = 0, output_price: Double = 0
    var revision = 0
}

private struct ProviderPreset: Decodable, Identifiable {
    let id, title, url, hint: String
    let `public`: Bool
}

struct GlobalModelsView: View {
    private enum Section: String, CaseIterable {
        case models = "模型与订阅"
        case providers = "API 连接"
    }
    private struct Challenge: Decodable { let url: URL, code: String, interval: Int }
    private struct Poll: Decodable { let pending: Bool, interval: Int }

    /// 命令行助手来源里的动作由设置中心执行：切换页面、选中助手或关闭面板。
    var onNewSession: (Agent) -> Void = { _ in }
    var onPresetModel: (String) -> Void = { _ in }
    var onSelectModel: (Agent) -> Void = { _ in }

    @EnvironmentObject private var store: Workspace
    @LocalState private var section: Section = .models
    @LocalState private var sources = [ModelSource]()
    @LocalState private var cliAdapters = [CliAdapter]()
    @LocalState private var selectedSource = ""
    @LocalState private var exposed: Set<String> = []
    @LocalState private var scanned = [String]()
    @LocalState private var savingExposure = false
    @LocalState private var providers = [Provider]()
    @LocalState private var presets = [ProviderPreset]()
    @LocalState private var discovered = [String]()
    @LocalState private var modelSearch = ""
    @LocalState private var draft = Provider()
    @LocalState private var original = Provider()
    @LocalState private var discard: DiscardRequest?
    private var edited: Bool {
        draft != original || !key.isEmpty || modelsText != original.models.joined(separator: ", ")
    }
    @LocalState private var key = ""
    @LocalState private var modelsText = ""
    @LocalState private var client = ""
    @LocalState private var busy = false
    @LocalState private var removing = false
    @LocalState private var issue: String?
    @LocalState private var capabilityConfig: CapabilityConfig?
    @LocalState private var capabilityStatus = ""
    @LocalState private var capabilityError = false
    @LocalState private var editingCapabilities = false
    @LocalState private var accountTask: Task<Void, Never>?
    @LocalState private var accountStatus = ""
    @LocalState private var authTask: Task<Void, Never>?
    @LocalState private var challenge: Challenge?

    private var visibleSections: [Section] {
        Section.allCases
    }
    private var loadedSources: [ModelSource] { sources.filter { $0.state == "loaded" } }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 6) {
                ForEach(visibleSections, id: \.self) { item in
                    let active = section == item
                    Button {
                        section = item
                    } label: {
                        Text(item.rawValue)
                            .font(.callout.weight(active ? .semibold : .regular))
                            .foregroundStyle(active ? Color.clay : Color.inkSecondary)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(active ? Color.claySoft : Color.surface, in: Capsule())
                            .overlay(Capsule().stroke(active ? Color.clayBorder : Color.hairline, lineWidth: 1))
                    }
                    .buttonStyle(.plain)
                }
                Spacer()
                if busy { ProgressView().controlSize(.small) }
            }

            capabilitySettings

            switch section {
            case .models: modelsAndAuth
            case .providers: providersSplit
            }

            if !accountStatus.isEmpty {
                HStack {
                    Text(accountStatus).font(.callout).foregroundStyle(Color.inkSecondary)
                    if accountTask != nil {
                        Button("取消等待") { cancelAccount() }
                            .buttonStyle(SoftPillStyle(tint: .clay))
                    }
                }
            }

            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled).lineLimit(3)
            }
        }
        .preference(key: EditedForm.self, value: edited)
        .confirmDiscard($discard)
        .onDisappear { cancelAccount(); authTask?.cancel() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in cancelAccount() }
        .task { await refresh() }
        .onAppear {
            if !visibleSections.contains(section) { section = .models }
        }
        .onChange(of: visibleSections) { _, sections in
            if !sections.contains(section) { section = .models }
        }
        .sheet(isPresented: $editingCapabilities) {
            CapabilityConfigEditor { config in
                capabilityConfig = config
                updateCapabilityModels("已保存并应用 \(config.rules) 条规则。")
            }
        }
        .confirmationDialog("移除 \(draft.name) 的 API 连接？使用此连接的助手将需要重新选模型。", isPresented: $removing) {
            Button("移除连接", role: .destructive) { saveProvider(true) }
        }
    }

    private var capabilitySettings: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Text("模型能力兜底").font(.callout.weight(.semibold))
                Button("编辑配置") { editingCapabilities = true }
                Button("重新加载") { reloadCapabilityConfig() }
                Spacer()
            }
            .disabled(!store.online || busy)
            Text("上游未列出思考档位时，按模型名匹配本地规则。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
            if let config = capabilityConfig {
                Text(config.path).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary)
                    .lineLimit(1).truncationMode(.middle).textSelection(.enabled).help(config.path)
                if let warning = config.warning, capabilityStatus.isEmpty {
                    Text(warning).font(.caption).foregroundStyle(Color.statusDanger)
                }
            }
            if !capabilityStatus.isEmpty {
                Text(capabilityStatus).font(.caption)
                    .foregroundStyle(capabilityError ? Color.statusDanger : Color.inkSecondary)
            }
        }
    }

    private func reloadCapabilityConfig() {
        busy = true
        capabilityStatus = ""
        Task {
            do {
                let config: CapabilityConfig = try await store.api.read("model-capabilities/reload", "POST")
                capabilityConfig = config
                await refreshCapabilityModels("已加载 \(config.rules) 条规则。")
            } catch {
                capabilityError = true
                capabilityStatus = error.localizedDescription
            }
            busy = false
        }
    }

    private func updateCapabilityModels(_ message: String) {
        busy = true
        Task {
            await refreshCapabilityModels(message)
            busy = false
        }
    }

    private func refreshCapabilityModels(_ message: String) async {
        capabilityError = false
        capabilityStatus = message
        do {
            let catalog: ModelChoices = try await store.api.read("models")
            store.models = catalog.models
        } catch {
            capabilityError = true
            capabilityStatus = "\(message)界面模型列表刷新失败：\(error.localizedDescription)"
        }
    }

    private var modelsAndAuth: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack(alignment: .top) {
                    SectionHeading(
                        title: "模型订阅",
                        subtitle: "每个订阅、本机服务或 API 连接占一个格子。点开后可看到它载入了哪些模型，并勾选披露到模型选择器的模型。"
                    )
                    Spacer()
                    StatusPill(
                        text: loadedSources.isEmpty ? "尚未载入模型" : "已载入 \(loadedSources.count) 个来源",
                        tint: loadedSources.isEmpty ? .inkSecondary : .statusSuccess,
                        icon: loadedSources.isEmpty ? nil : "checkmark"
                    )
                }

                if !loadedSources.isEmpty {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 6) {
                            Text("当前载入").font(.caption).foregroundStyle(Color.inkSecondary)
                            ForEach(loadedSources) { source in
                                StatusPill(text: "\(source.name) · \(source.exposed)", tint: .statusSuccess, icon: "cube")
                            }
                        }
                    }
                }

                LazyVGrid(
                    columns: [GridItem(.adaptive(minimum: 168, maximum: 230), spacing: 10)],
                    alignment: .leading,
                    spacing: 10
                ) {
                    ForEach(sources) { source in
                        Button { select(source) } label: {
                            SourceTile(source: source, active: source.id == selectedSource)
                        }
                        .buttonStyle(.plain)
                    }
                }

                if let source = sources.first(where: { $0.id == selectedSource }) {
                    sourceDetail(source)
                }

                HStack {
                    Button("添加 API 或 OpenCode Go") { section = .providers }
                    Button("显示 API 配置文件…") {
                        let file = store.service.root.appendingPathComponent(".env")
                        NSWorkspace.shared.activateFileViewerSelecting([FileManager.default.fileExists(atPath: file.path) ? file : store.service.root])
                    }
                    Text("面板保存的连接即时生效。手工修改 .env 后请重启 DogO。")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }
            }
            .padding(2)
        }
    }

    @ViewBuilder private func sourceDetail(_ source: ModelSource) -> some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .top) {
                    SectionHeading(title: source.name, subtitle: source.detail)
                    Spacer()
                    StatusPill(text: source.stateLabel, tint: source.stateTint, icon: source.stateIcon)
                }
                if source.id == "chatgpt" {
                    chatGPTActions(source)
                } else if source.id == "grok" {
                    grokActions()
                } else if source.kind == "local" {
                    localActions()
                } else if source.kind == "gateway" {
                    gatewayActions(source)
                } else if source.kind == "cli" {
                    cliActions(source)
                }
                modelChecklist(source)
            }
        }.padding(2)
    }

    @ViewBuilder private func chatGPTActions(_ source: ModelSource) -> some View {
        HStack(spacing: 8) {
            Button(source.models.isEmpty ? "使用 ChatGPT 登录" : "重新登录 ChatGPT") { authorize(true) }
                .buttonStyle(.borderedProminent)
                .disabled(busy)
            if !source.models.isEmpty {
                Button("断开 ChatGPT 订阅") { authorize(false) }
                    .disabled(busy)
            }
            Spacer()
            Text("通过 OpenAI 官方授权读取订阅可用模型。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        }
    }

    @ViewBuilder private func grokActions() -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("需要为本应用注册的公开客户端 ID。登录后读取账号可用模型，API 使用可能单独计费。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
            HStack(spacing: 8) {
                TextField("xAI OAuth Client ID", text: $client).textFieldStyle(.roundedBorder)
                Button("设备登录") { loginGrok() }.disabled(client.isEmpty || authTask != nil)
                if store.models.contains(where: { $0.id.hasPrefix("grok/") }) {
                    Button("清除本地登录") {
                        Task {
                            do { _ = try await store.api.request("grok", "POST", ["action": "logout"]); await refresh() }
                            catch { issue = error.localizedDescription }
                        }
                    }
                }
            }
            if let challenge {
                HStack(spacing: 10) {
                    Text(verbatim: challenge.code).font(.title3.monospaced()).textSelection(.enabled)
                    CopyButton(text: challenge.code)
                    Link("前往 xAI 确认", destination: challenge.url)
                    ProgressView().controlSize(.small)
                    Button("取消登录") { authTask?.cancel() }
                }
            }
        }
    }

    @ViewBuilder private func localActions() -> some View {
        HStack(spacing: 8) {
            Button("扫描本机模型") { Task { await scanLocal() } }.disabled(busy)
            Text("读取本机 oMLX 的 /v1/models，不发起推理。勾选的模型会加入本机披露列表。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        }
    }

    @ViewBuilder private func gatewayActions(_ source: ModelSource) -> some View {
        HStack(spacing: 8) {
            if source.id.contains(":") {
                Button("编辑连接") { openProvider(source) }
            }
            Text("API 连接的模型列表在该连接的设置中修改，这里只显示已经披露的模型。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        }
    }

    /// 命令行助手：路径与登录命令来自后端元数据，这里不再硬编码任何 CLI 名称。
    @ViewBuilder private func cliActions(_ source: ModelSource) -> some View {
        let model = "cli/" + String(source.id.dropFirst("cli:".count))
        let assistants = store.agents.filter { $0.usesCLI(model) }
        let selectable = !source.models.isEmpty || assistants.contains { $0.model != model }
        VStack(alignment: .leading, spacing: 8) {
            if let info = cliAdapters.first(where: { $0.id == source.id }) {
                Text(verbatim: info.configured ? "\(info.key)=\(info.path)" : "\(info.key)=（未配置）")
                    .font(.caption.monospaced())
                    .foregroundStyle(Color.inkSecondary)
                    .textSelection(.enabled)
                HStack(spacing: 8) {
                    Text("终端登录").font(.callout).foregroundStyle(Color.inkSecondary)
                    Text(verbatim: info.login).font(.caption.monospaced()).textSelection(.enabled).lineLimit(2)
                    CopyButton(text: info.login)
                }
            }
            HStack(spacing: 8) {
                Button("重新扫描模型") { rescanCLI() }.disabled(busy)
                Button("打开数据目录") { NSWorkspace.shared.open(store.service.root) }
                    .buttonStyle(SoftPillStyle())
            }
            Text("路径变化时，在数据目录的 .env 文件中填写上面的变量和程序绝对路径，重新启动 DogO。CLI 更新后重新扫描即可刷新模型列表。命令行助手只接收文本，不传 DogO 工具，也没有思考档位。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
            ForEach(assistants.prefix(selectable ? assistants.count : 1)) { agent in
                HStack {
                    Button("用「\(agent.name)」新建会话") { onNewSession(agent) }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(source.state == "off")
                    if selectable {
                        Text(store.models.first { $0.id == agent.model }?.sourcedName
                             ?? agent.modelLabel(in: store.models))
                            .font(.caption)
                            .foregroundStyle(Color.inkSecondary)
                            .lineLimit(1)
                        Spacer()
                        Button("选择模型") { onSelectModel(agent) }
                            .buttonStyle(SoftPillStyle())
                            .disabled(source.state == "off")
                    }
                }
            }
            if source.state != "off" && (selectable || assistants.isEmpty) {
                Button("创建独立助手") { onPresetModel(model) }
                    .buttonStyle(SoftPillStyle(tint: .clay))
            }
        }
    }

    private struct ModelRow: Identifiable {
        let id: String
        let name: String
        /// 本机扫描到但尚未保存的模型。
        let pending: Bool
    }

    private func checklistRows(_ source: ModelSource) -> [ModelRow] {
        var rows = source.models.map { ModelRow(id: $0.id, name: $0.name, pending: false) }
        let known = Set(rows.map(\.id))
        for alias in scanned where !known.contains("omlx/" + alias) {
            rows.append(ModelRow(id: "omlx/" + alias, name: alias, pending: true))
        }
        return rows
    }

    @ViewBuilder private func modelChecklist(_ source: ModelSource) -> some View {
        let rows = checklistRows(source)
        Divider().overlay(Color.hairline)
        HStack {
            Text(source.editable ? "披露的模型" : "此连接的模型").font(.callout.weight(.medium))
            Spacer()
            Text(source.editable ? "\(source.exposed)/\(source.models.count) 个进入模型选择器" : "\(source.models.count) 个全部可用")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        }
        if rows.isEmpty {
            Text("此来源暂无模型。").font(.callout).foregroundStyle(Color.inkSecondary)
        } else {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 4) {
                    ForEach(rows) { row in
                        if source.editable {
                            Toggle(isOn: Binding(
                                get: { exposed.contains(row.id) },
                                set: { on in toggle(row.id, on: on) }
                            )) {
                                modelRow(row)
                            }
                            .toggleStyle(.checkbox)
                            .disabled(savingExposure)
                        } else {
                            modelRow(row).padding(.vertical, 2)
                        }
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.frame(height: min(200, CGFloat(max(1, rows.count)) * 26))
        }
    }

    private func modelRow(_ row: ModelRow) -> some View {
        HStack(spacing: 8) {
            Text(row.name).lineLimit(1)
            if row.pending { StatusPill(text: "本机扫描", tint: .statusInfo) }
            Spacer()
            Text(row.id).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary).lineLimit(1)
        }
    }

    private var providersSplit: some View {
        HStack(alignment: .top, spacing: 14) {
            VStack(alignment: .leading, spacing: 8) {
                Button { $discard.check(edited) { edit(Provider()) } } label: {
                    Label("新建连接", systemImage: "plus")
                }
                .buttonStyle(SoftPillStyle(active: draft.revision == 0, tint: .clay))

                ScrollView {
                    VStack(alignment: .leading, spacing: 4) {
                        ForEach(providers) { p in
                            Button { $discard.check(edited) { edit(p) } } label: {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(p.name).fontWeight(.medium).lineLimit(1)
                                    Text("\(p.models.count) 个模型").font(.caption).foregroundStyle(Color.inkSecondary)
                                }
                            }
                            .buttonStyle(RailButton(selected: draft.id == p.id && draft.revision > 0, accent: true))
                        }
                    }
                }
            }
            .frame(width: 175)
            .disabled(busy)

            Divider().overlay(Color.hairline)

            ScrollView {
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 10) {
                        SectionHeading(title: draft.revision == 0 ? "添加 API 连接" : "编辑 \(draft.name)")
                        connectionFields
                        modelFields
                        TextField("可选备用模型，须在同一连接的模型列表中", text: $draft.fallback)
                        Text("配置对所有助手生效。连接和密钥保存在仅当前用户可读写的本地配置文件中。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                        HStack {
                            if draft.revision > 0 {
                                Button("移除", role: .destructive) { removing = true }
                            }
                            Spacer()
                            Button("保存连接") { saveProvider(false) }
                                .buttonStyle(.borderedProminent)
                                .disabled(busy || draft.name.isEmpty || draft.url.isEmpty || selectedModels.isEmpty || !hasUsableKey)
                        }
                    }.textFieldStyle(.roundedBorder)
                }.padding(2)
            }.disabled(busy)
        }
    }

    private var preset: ProviderPreset? { presets.first { $0.url == draft.url } }
    private var trimmedKey: String { key.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canReuseSavedKey: Bool { draft.revision > 0 && draft.url == original.url }
    private var hasUsableKey: Bool { !trimmedKey.isEmpty || canReuseSavedKey }
    private var selectedModels: [String] {
        modelsText.split { $0 == "," || $0 == "，" }
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    @ViewBuilder private var connectionFields: some View {
        if draft.revision == 0 {
            Menu(preset?.title ?? "选择服务 · 自定义 API") {
                ForEach(presets) { item in
                    Button(item.title) {
                        $discard.check(edited) { edit(Provider(name: item.id, url: item.url)) }
                    }
                }
                Divider()
                Button("自定义 API") { $discard.check(edited) { edit(Provider()) } }
            }
        }
        if let preset {
            Text(preset.hint).font(.callout).foregroundStyle(Color.inkSecondary)
            if draft.revision == 0 { Text(preset.url).font(.caption.monospaced()).textSelection(.enabled) }
        }
        TextField("标识，如 deepseek", text: $draft.name).disabled(draft.revision > 0)
        if preset == nil || draft.revision > 0 {
            TextField("完整地址，以 /chat/completions 或 /responses 结尾", text: Binding(
                get: { draft.url },
                set: { url in
                    if draft.url != url { discovered = []; modelSearch = "" }
                    draft.url = url
                }))
        }
        SecureField(canReuseSavedKey ? "留空沿用原密钥，修改地址须重新填写" : "API Key", text: $key)
            .onChange(of: key) { _, _ in
                if preset?.public == false { discovered = []; modelSearch = "" }
            }
    }

    @ViewBuilder private var modelFields: some View {
        if let preset {
            HStack {
                Button(discovered.isEmpty ? "读取模型列表" : "刷新列表") { discoverModels() }
                    .disabled(!preset.public && !hasUsableKey)
                Text(preset.public ? "公开目录，不校验密钥或套餐权限" : "用当前密钥读取，不发起推理")
                    .font(.caption).foregroundStyle(Color.inkSecondary)
            }
        }
        if !discovered.isEmpty {
            let selected = selectedModels
            let results = discovered.filter { modelSearch.isEmpty || $0.localizedCaseInsensitiveContains(modelSearch) }
            TextField("搜索 \(discovered.count) 个模型", text: $modelSearch)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 6) {
                    ForEach(results, id: \.self) { id in
                        Toggle(id, isOn: Binding(
                            get: { selected.contains(id) },
                            set: { enabled in
                                var next = selectedModels.filter { $0 != id }
                                if enabled { next.append(id) }
                                else if draft.fallback == id { draft.fallback = "" }
                                modelsText = next.joined(separator: ", ")
                            }))
                            .toggleStyle(.checkbox)
                    }
                    if results.isEmpty { Text("未找到匹配模型").foregroundStyle(Color.inkSecondary) }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }.frame(height: min(160, CGFloat(max(1, results.count)) * 26))
        }
        TextField("模型 ID，可手动填写多个，用逗号分隔", text: $modelsText, axis: .vertical)
            .lineLimit(1...4)
    }

    private func discoverModels() {
        struct ModelList: Decodable { let models: [String] }
        busy = true
        issue = nil
        Task { @MainActor in
            defer { busy = false }
            do {
                let result: ModelList = try await store.api.read("providers/models", "POST", [
                    "name": draft.name, "url": draft.url, "revision": draft.revision, "api_key": trimmedKey
                ])
                discovered = result.models
                modelSearch = ""
            } catch { issue = error.localizedDescription }
        }
    }

    private func edit(_ p: Provider) {
        original = p
        discovered = []; modelSearch = ""
        issue = nil; key = ""; draft = p; modelsText = p.models.joined(separator: ", ")
    }

    private func cancelAccount() {
        guard let task = accountTask else { return }
        task.cancel()
        store.service.cancelAccount()
    }

    private func authorize(_ login: Bool) {
        guard !busy else { return }
        busy = true
        issue = nil
        accountStatus = login ? "请在浏览器确认授权，随后会自动读取模型。最多等待授权 5 分钟。" : "正在断开订阅…"
        accountTask = Task { @MainActor in
            defer { busy = false; accountTask = nil }
            do {
                try await store.service.chatGPTAccount(login ? "--login-chatgpt" : "--logout-chatgpt")
                try Task.checkCancellation()
                accountStatus = "正在刷新模型列表…"
                if !store.online { await store.connect() }
                await refresh()
                try Task.checkCancellation()
                let count = sources.first { $0.id == "chatgpt" }?.models.count ?? 0
                accountStatus = login ? "已读取 \(count) 个 ChatGPT 模型。" : "已断开 ChatGPT 订阅。"
            } catch {
                accountStatus = Task.isCancelled ? "已取消等待。" : ""
                if !Task.isCancelled {
                    if !login && store.online { await refresh() }
                    issue = error.localizedDescription
                }
            }
        }
    }

    private func loginGrok() {
        issue = nil
        let api = store.api
        authTask = Task {
            defer { authTask = nil; challenge = nil }
            do {
                let next: Challenge = try await api.read("grok", "POST", ["action": "login", "client_id": client])
                challenge = next
                var delay = next.interval
                while true {
                    try await Task.sleep(for: .seconds(delay))
                    let poll: Poll = try await api.read("grok", "POST", ["action": "poll"])
                    if !poll.pending { await refresh(); break }
                    delay = poll.interval
                }
            } catch {
                if Task.isCancelled {
                    // 原任务的取消已中止轮询。清理同一服务中的设备码必须使用新的任务。
                    await Task { _ = try? await api.request("grok", "POST", ["action": "cancel"]) }.value
                } else { issue = error.localizedDescription }
            }
        }
    }

    private func refresh() async {
        struct Catalog: Decodable { let providers: [Provider], presets: [ProviderPreset] }
        guard store.online else { return }
        var failure: String?
        var warning: String?
        do { capabilityConfig = try await store.api.read("model-capabilities") }
        catch { failure = error.localizedDescription }
        do {
            let catalog: ModelChoices = try await store.api.read("models")
            store.models = catalog.models
            warning = catalog.warning
        } catch { failure = error.localizedDescription }
        do {
            let list: ModelSources = try await store.api.read("model-sources")
            sources = list.sources
            cliAdapters = list.cli ?? []
            if warning == nil { warning = list.warning }
            syncSelection()
        } catch { if failure == nil { failure = error.localizedDescription } }
        do {
            let list: Catalog = try await store.api.read("providers")
            providers = list.providers
            presets = list.presets
        } catch { if failure == nil { failure = error.localizedDescription } }
        issue = failure ?? warning
    }

    /// 选中一个来源后，勾选框跟随它当前披露的模型。
    private func select(_ source: ModelSource) {
        selectedSource = source.id
        scanned = []
        issue = nil
        syncSelection()
    }

    private func syncSelection() {
        guard let current = sources.first(where: { $0.id == selectedSource }) else {
            guard let first = sources.first(where: { $0.state == "loaded" }) ?? sources.first else { return }
            selectedSource = first.id
            exposed = Set(first.models.filter(\.exposed).map(\.id))
            return
        }
        exposed = Set(current.models.filter(\.exposed).map(\.id))
        scanned.removeAll { alias in current.models.contains { $0.id == "omlx/" + alias } }
    }

    private func toggle(_ id: String, on: Bool) {
        // 请求期间的勾选框保持禁用，避免两次提交互相覆盖。
        guard !savingExposure else { return }
        if on { exposed.insert(id) } else { exposed.remove(id) }
        savingExposure = true
        let source = selectedSource
        let ids = Array(exposed)
        Task {
            defer { savingExposure = false }
            do {
                let result: ModelSources = try await store.api.read("model-sources", "PUT", ["id": source, "exposed": ids])
                sources = result.sources
                if selectedSource == source { syncSelection() }
                let catalog: ModelChoices = try await store.api.read("models")
                store.models = catalog.models
            } catch {
                issue = error.localizedDescription
                if selectedSource == source { syncSelection() }
            }
        }
    }

    private func scanLocal() async {
        struct Local: Decodable { let models: [String] }
        busy = true
        issue = nil
        defer { busy = false }
        do {
            let result: Local = try await store.api.read("model-sources/local", "POST", [:])
            let known = Set(sources.first { $0.id == selectedSource }?.models.map(\.id) ?? [])
            scanned = result.models.filter { !known.contains("omlx/" + $0) }
            if result.models.isEmpty { issue = "本机 oMLX 没有返回任何模型。" }
        } catch { issue = error.localizedDescription }
    }

    /// 重新发现本机命令行助手。后端会启动子进程读取 --help，可能需要数秒。
    private func rescanCLI() {
        busy = true
        issue = nil
        Task { @MainActor in
            defer { busy = false }
            do {
                let _: ModelSources = try await store.api.read("model-sources/cli", "POST", [:])
                await refresh()
            } catch { issue = error.localizedDescription }
        }
    }

    private func openProvider(_ source: ModelSource) {
        let name = source.id.split(separator: ":").last.map(String.init) ?? ""
        guard let provider = providers.first(where: { $0.name.lowercased() == name.lowercased() }) else {
            issue = "这个来源来自 .env。请手工编辑 .env 后重启 DogO。"
            return
        }
        $discard.check(edited) {
            edit(provider)
            section = .providers
        }
    }

    private func saveProvider(_ delete: Bool) {
        busy = true
        Task {
            defer { busy = false }
            do {
                draft.models = selectedModels
                var data = try JSONSerialization.jsonObject(with: JSONEncoder().encode(draft)) as? [String: Any] ?? [:]
                if !delete { data["api_key"] = trimmedKey }
                _ = try await store.api.request("providers", delete ? "DELETE" : "PUT", data)
                await refresh()
                edit(Provider())
            } catch { issue = error.localizedDescription }
        }
    }
}

import SwiftUI

private struct Provider: Codable, Identifiable, Equatable {
    var id: String { name }
    var name = "", url = "", models = [String](), fallback = ""
    var input_price: Double = 0, output_price: Double = 0
    var revision = 0
}
private struct Meter: Decodable, Identifiable {
    let model: String, tokens: Int, requests: Int, estimated: Int, usd: Double?
    var id: String { model }
}

struct GlobalModelsView: View {
    private enum Section: String, CaseIterable {
        case models = "模型与订阅"
        case providers = "API 供应商"
        case usage = "本月用量 · UTC"
    }
    private struct Challenge: Decodable { let url: URL, code: String, interval: Int }
    private struct Poll: Decodable { let pending: Bool, interval: Int }

    @EnvironmentObject private var store: Workspace
    @LocalState private var section: Section = .models
    @LocalState private var choices = [ModelChoice]()
    @LocalState private var providers = [Provider]()
    @LocalState private var usage = [Meter]()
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
    @LocalState private var accountTask: Task<Void, Never>?
    @LocalState private var accountStatus = ""
    @LocalState private var authTask: Task<Void, Never>?
    @LocalState private var challenge: Challenge?

    private var subscriptions: Int { choices.filter { $0.id.hasPrefix("chatgpt/") }.count }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 6) {
                ForEach(Section.allCases, id: \.self) { item in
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

            switch section {
            case .models: modelsAndAuth
            case .providers: providersSplit
            case .usage: usageList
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
        .confirmationDialog("移除 \(draft.name) 的 API 连接？使用此连接的助手将需要重新选模型。", isPresented: $removing) {
            Button("移除连接", role: .destructive) { saveProvider(true) }
        }
    }

    private var modelsAndAuth: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            SectionHeading(title: "ChatGPT 订阅", subtitle: "通过 OpenAI 官方授权读取订阅可用模型。")
                            Spacer()
                            if subscriptions > 0 {
                                StatusPill(text: "已连接 · \(subscriptions) 个模型", tint: .statusSuccess)
                            }
                        }
                        HStack(spacing: 8) {
                            Button(subscriptions == 0 ? "使用 ChatGPT 登录" : "重新登录 ChatGPT") { authorize(true) }
                                .buttonStyle(.borderedProminent)
                                .disabled(busy)
                            if subscriptions > 0 {
                                Button("断开 ChatGPT 订阅") { authorize(false) }
                                    .disabled(busy)
                            }
                        }
                    }
                }

                SurfaceCard {
                    VStack(alignment: .leading, spacing: 8) {
                        SectionHeading(
                            title: "Grok · xAI OAuth",
                            subtitle: "需要为本应用注册的公开客户端 ID。登录后读取账号可用模型，API 使用可能单独计费。"
                        )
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

                SurfaceCard {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            SectionHeading(title: "可用模型目录")
                            Spacer()
                            StatusPill(text: "\(choices.count) 项", tint: .inkSecondary)
                        }
                        if choices.isEmpty {
                            Text("尚无已配置模型").font(.callout).foregroundStyle(Color.inkSecondary)
                        } else {
                            ForEach(choices) { choice in
                                if choice.id != choices.first?.id { Divider().overlay(Color.hairline) }
                                HStack(spacing: 10) {
                                    Image(systemName: choice.id.hasPrefix("cli/") ? "terminal" : "cube")
                                        .foregroundStyle(Color.clay)
                                    Text(choice.label).lineLimit(1)
                                    Spacer()
                                    Text(choice.id).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary).lineLimit(1)
                                }
                                .padding(.vertical, 4)
                            }
                        }
                    }
                }

                HStack {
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
                        TextField("标识，如 deepseek", text: $draft.name).disabled(draft.revision > 0)
                        TextField("完整 HTTPS 地址，结尾为 /chat/completions 或 /responses", text: $draft.url)
                        SecureField(draft.revision == 0 ? "API Key" : "留空沿用原密钥，修改地址须重新填写", text: $key)
                        TextField("模型 ID，用英文逗号分隔", text: $modelsText)
                        TextField("可选备用模型，须在同一连接的模型列表中", text: $draft.fallback)
                        HStack {
                            LabeledContent("输入") { TextField("0", value: $draft.input_price, format: .number) }
                            LabeledContent("输出") { TextField("0", value: $draft.output_price, format: .number) }
                            Text("美元 / 百万 tokens").font(.caption).foregroundStyle(Color.inkSecondary)
                        }
                        Text("配置对所有助手生效。连接和密钥保存在仅当前用户可读写的本地配置文件中。")
                            .font(.caption).foregroundStyle(Color.inkSecondary)
                        HStack {
                            if draft.revision > 0 {
                                Button("移除", role: .destructive) { removing = true }
                            }
                            Spacer()
                            Button("保存连接") { saveProvider(false) }
                                .buttonStyle(.borderedProminent)
                                .disabled(busy || draft.name.isEmpty)
                        }
                    }.textFieldStyle(.roundedBorder)
                }.padding(2)
            }.disabled(busy)
        }
    }

    private var usageList: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 8) {
                        SectionHeading(
                            title: "本月模型用量 · UTC",
                            subtitle: "模型未提供用量时按请求和回复大小估算。费用根据填写的单价估算，实际扣费以供应商为准。"
                        )
                        if usage.isEmpty {
                            Text("本月暂无模型请求").font(.callout).foregroundStyle(Color.inkSecondary).padding(.top, 4)
                        } else {
                            ForEach(usage) { item in
                                if item.id != usage.first?.id { Divider().overlay(Color.hairline) }
                                HStack {
                                    Text(item.model).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                                    Spacer()
                                    Text("\(item.requests) 次调用").foregroundStyle(Color.inkSecondary)
                                    Text((item.estimated > 0 ? "约 " : "") + "\(item.tokens.formatted()) tokens")
                                    if let usd = item.usd {
                                        StatusPill(text: String(format: "≈ $%.5f", usd), tint: .clay)
                                    }
                                }
                                .font(.callout.monospacedDigit())
                                .padding(.vertical, 4)
                            }
                        }
                    }
                }
            }.padding(2)
        }
    }

    private func edit(_ p: Provider) {
        original = p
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
                accountStatus = login ? "已读取 \(subscriptions) 个 ChatGPT 模型。" : "已断开 ChatGPT 订阅。"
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
        authTask = Task {
            defer { authTask = nil; challenge = nil }
            do {
                let next: Challenge = try await store.api.read("grok", "POST", ["action": "login", "client_id": client])
                challenge = next
                var delay = next.interval
                while true {
                    try await Task.sleep(for: .seconds(delay))
                    let poll: Poll = try await store.api.read("grok", "POST", ["action": "poll"])
                    if !poll.pending { await refresh(); break }
                    delay = poll.interval
                }
            } catch {
                if Task.isCancelled { _ = try? await store.api.request("grok", "POST", ["action": "cancel"]) }
                else { issue = error.localizedDescription }
            }
        }
    }

    private func refresh() async {
        struct Catalog: Decodable { let providers: [Provider] }
        struct Usage: Decodable { let usage: [Meter] }
        guard store.online else { return }
        do {
            let catalog: ModelChoices = try await store.api.read("models")
            choices = catalog.models
            store.models = choices
            let list: Catalog = try await store.api.read("providers")
            providers = list.providers
            let totals: Usage = try await store.api.read("usage")
            usage = totals.usage
            issue = catalog.warning
        } catch { issue = error.localizedDescription }
    }

    private func saveProvider(_ delete: Bool) {
        busy = true
        Task {
            defer { busy = false }
            do {
                draft.models = modelsText.split(separator: ",").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
                var data = try JSONSerialization.jsonObject(with: JSONEncoder().encode(draft)) as? [String: Any] ?? [:]
                if !delete { data["api_key"] = key }
                _ = try await store.api.request("providers", delete ? "DELETE" : "PUT", data)
                await refresh()
                edit(Provider())
            } catch { issue = error.localizedDescription }
        }
    }
}

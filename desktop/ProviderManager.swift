import SwiftUI

private struct Provider: Codable, Identifiable {
    var id: String { name }
    var name = "", url = "", models = [String](), fallback = ""
    var input_price: Double = 0, output_price: Double = 0
    var monthly_tokens = 0, revision = 0
}
private struct Meter: Codable, Identifiable {
    let model: String, provider: String, tokens: Int, requests: Int, estimated: Int, usd: Double?
    var id: String { model }
}

struct ProviderManager: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var providers = [Provider]()
    @LocalState private var usage = [Meter]()
    @LocalState private var draft = Provider()
    @LocalState private var key = ""
    @LocalState private var models = ""
    @LocalState private var client = ""
    @LocalState private var busy = false
    @LocalState private var removing = false
    @LocalState private var issue: String?
    @LocalState private var authTask: Task<Void,Never>?
    @LocalState private var challenge: Challenge?
    private struct Challenge: Decodable { let url: URL, code: String, interval: Int }
    private struct Poll: Decodable { let pending: Bool, interval: Int }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("全局模型连接").font(.title2.bold())
                Spacer()
                Button("完成") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            HStack(alignment: .top, spacing: 18) {
                VStack(alignment: .leading, spacing: 8) {
                    Text("API 供应商").font(.headline)
                    Button("新建连接",systemImage:"plus") { edit(Provider()) }
                    ForEach(providers) { p in
                        Button { edit(p) } label: {
                            VStack(alignment:.leading) {
                                Text(p.name).bold()
                                Text("\(p.models.count) 个模型").font(.caption)
                                if p.monthly_tokens > 0 {
                                    let used = usage.filter { $0.provider == p.name.lowercased() }.reduce(0) { $0 + $1.tokens }
                                    ProgressView(value: min(1,Double(used)/Double(p.monthly_tokens)))
                                    Text("\(used) / \(p.monthly_tokens)").font(.caption2.monospacedDigit())
                                }
                            }.padding(8).frame(maxWidth:.infinity,alignment:.leading)
                                .background(draft.id == p.id ? Color.mist : .clear,in: RoundedRectangle(cornerRadius: 8))
                        }.buttonStyle(.plain)
                    }
                }.frame(width:170)
                Divider()
                ScrollView {
                    VStack(alignment:.leading,spacing:12) {
                        connector
                        Divider()
                        grok
                        Divider()
                        Text("外部命令行助手").font(.headline)
                        Text("Grok 可使用设备登录或 API 连接。要使用本机的 WorkBuddy 或 Grok，请前往「设置 → 命令行助手」配置独立的文本助手。")
                            .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                        Divider()
                        Text("本月用量 · UTC").font(.headline)
                        if usage.isEmpty { Text("本月暂无模型请求").foregroundStyle(.secondary) }
                        ForEach(usage) { item in
                            HStack {
                                Text(item.model).lineLimit(1).truncationMode(.middle)
                                Spacer()
                                Text((item.estimated > 0 ? "约 " : "") + "\(item.tokens) tokens")
                                if let usd = item.usd { Text(String(format:"≈ $%.5f",usd)) }
                            }.monospacedDigit()
                        }
                        Text("模型未提供用量时按请求和回复大小估算。按填写的价格计算费用，实际扣费和订阅额度以供应商为准。").font(.caption).foregroundStyle(.secondary)
                    }.padding(6)
                }
            }
            if let issue { Text(issue).foregroundStyle(.red).textSelection(.enabled) }
        }
        .padding(22).frame(width: 790,height: 630).textFieldStyle(.roundedBorder)
        .task { await refresh() }
        .onDisappear { authTask?.cancel() }
        .confirmationDialog("移除 \(draft.name) 的 API 连接？使用此连接的助手将需要重新选模型。",isPresented:$removing) {
            Button("移除连接",role:.destructive) { save(true) }
        }
    }

    private var connector: some View {
        VStack(alignment:.leading,spacing:10) {
            Text(draft.revision == 0 ? "添加 API 连接" : "编辑 \(draft.name)").font(.headline)
            TextField("标识，如 deepseek",text:$draft.name).disabled(draft.revision > 0)
            TextField("完整 HTTPS 地址，结尾为 /chat/completions 或 /responses",text:$draft.url)
            SecureField(draft.revision == 0 ? "API Key" : "留空沿用原密钥，修改地址须重新填写",text:$key)
            TextField("模型 ID，用英文逗号分隔",text:$models)
            TextField("可选备用模型，须在同一连接的模型列表中",text:$draft.fallback)
            HStack {
                LabeledContent("输入") { TextField("0",value:$draft.input_price,format:.number) }
                LabeledContent("输出") { TextField("0",value:$draft.output_price,format:.number) }
                Text("美元 / 百万 tokens").font(.caption)
            }
            LabeledContent("本月 Token 预算，0 不限") { TextField("0",value:$draft.monthly_tokens,format:.number) }
            Text("配置对所有助手生效。连接和密钥保存在仅当前用户可读写的本地配置文件中。").font(.caption).foregroundStyle(.secondary)
            HStack {
                if draft.revision > 0 { Button("移除",role:.destructive) { removing = true } }
                Spacer()
                Button("保存连接") { save(false) }.buttonStyle(.borderedProminent).disabled(busy || draft.name.isEmpty)
            }
        }
    }

    private var grok: some View {
        VStack(alignment:.leading,spacing:8) {
            Text("Grok · xAI OAuth").font(.headline)
            Text("需要为本应用注册的公开客户端 ID。登录后读取账号可用模型，API 使用可能单独计费。").font(.caption)
            HStack {
                TextField("xAI OAuth Client ID", text:$client)
                Button("设备登录") { login() }.disabled(client.isEmpty || authTask != nil)
                if store.models.contains(where: { $0.id.hasPrefix("grok/") }) {
                    Button("清除本地登录") {
                        Task {
                            do { _ = try await store.api.request("grok","POST",["action":"logout"]); await refresh() }
                            catch { issue = error.localizedDescription }
                        }
                    }
                }
            }
            if let challenge {
                HStack {
                    Text(verbatim: challenge.code).font(.title3.monospaced()).textSelection(.enabled)
                    CopyButton(text: challenge.code)
                    Link("前往 xAI 确认",destination:challenge.url)
                    ProgressView().controlSize(.small)
                    Button("取消登录") { authTask?.cancel() }
                }
            }
        }
    }

    private func login() {
        issue = nil
        authTask = Task {
            defer { authTask = nil; challenge = nil }
            do {
                let next: Challenge = try await store.api.read("grok","POST",["action":"login","client_id":client])
                challenge = next
                var delay = next.interval
                while true {
                    try await Task.sleep(for: .seconds(delay))
                    let poll: Poll = try await store.api.read("grok","POST",["action":"poll"])
                    if !poll.pending { await refresh(); break }
                    delay = poll.interval
                }
            } catch {
                if Task.isCancelled { _ = try? await store.api.request("grok","POST",["action":"cancel"]) }
                else { issue = error.localizedDescription }
            }
        }
    }
    private func edit(_ p: Provider) {
        issue = nil; key = ""; draft = p; models = p.models.joined(separator:", ")
    }
    private func refresh() async {
        struct Catalog:Decodable { let providers: [Provider] }
        struct Usage:Decodable { let usage: [Meter] }
        do {
            let list: Catalog = try await store.api.read("providers")
            providers = list.providers
            let totals: Usage = try await store.api.read("usage")
            usage = totals.usage
            await store.refreshModels()
        } catch { issue = error.localizedDescription }
    }
    private func save(_ delete: Bool) {
        busy = true
        Task {
            defer { busy = false }
            do {
                draft.models = models.split(separator:",").map { $0.trimmingCharacters(in:.whitespacesAndNewlines) }
                var data = try JSONSerialization.jsonObject(with: JSONEncoder().encode(draft)) as? [String:Any] ?? [:]
                if !delete { data["api_key"] = key }
                _ = try await store.api.request("providers",delete ? "DELETE" : "PUT",data)
                await refresh()
                edit(Provider())
            } catch { issue = error.localizedDescription }
        }
    }
}

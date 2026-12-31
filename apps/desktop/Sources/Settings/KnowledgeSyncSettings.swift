import SwiftUI

struct KnowledgeSyncSettings: View {
    @EnvironmentObject private var store: Workspace
    @LocalState private var status: KnowledgeSyncStatus?
    @LocalState private var endpoint = ""
    @LocalState private var code = ""
    @LocalState private var projects: [String: String] = [:]
    @LocalState private var busy = false
    @LocalState private var issue: String?
    @LocalState private var confirmUnlink = false
    @LocalState private var showItems = false

    private var edited: Bool { projects != (status?.projects ?? [:]) }
    private var address: String { endpoint.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack {
                    Text("调度 Agent 选择共享的经验。聊天、命令和工具回执留在本机。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                    Spacer()
                    if busy { ProgressView().controlSize(.small) }
                    Button("刷新", systemImage: "arrow.clockwise") { submit() }
                        .buttonStyle(SoftPillStyle()).disabled(edited)
                }
                if let message = issue ?? status?.last_error {
                    Label(message, systemImage: "exclamationmark.circle")
                        .foregroundStyle(Color.statusDanger).font(.callout).textSelection(.enabled)
                }
                if let status {
                    if !status.available {
                        ContentUnavailableView("此版本未启用经验同步插件", systemImage: "puzzlepiece.extension")
                    } else {
                        Label("服务器以明文保存提炼后的经验。共享库仅供本人设备使用，请勿给他人配对码。", systemImage: "lock.shield")
                            .font(.callout).foregroundStyle(Color.inkSecondary)
                            .fixedSize(horizontal: false, vertical: true)
                        if status.paired {
                            device(status)
                            mapping(status)
                        } else {
                            pairing
                        }
                    }
                }
            }
            .padding(2)
            .disabled(busy)
        }
        .preference(key: EditedForm.self, value: edited)
        .task { await update(nil) }
        .onDisappear { code = "" }
        .sheet(isPresented: $showItems) {
            SharedKnowledgeView(api: store.api)
        }
        .alert("解除本机绑定？", isPresented: $confirmUnlink) {
            Button("取消", role: .cancel) {}
            Button("解除绑定", role: .destructive) { submit(.unlink) }
        } message: {
            Text("这会移除本机配对信息，重新连接需要新的配对码。服务器保留已同步经验，请联系管理员单独撤销此设备的访问权限。")
        }
    }

    private var pairing: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 12) {
                SectionHeading(title: "配对这台电脑",
                               subtitle: "向管理员获取 HTTPS 地址和一次性配对码。配对后自动同步，可单独撤销设备授权。")
                Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 10) {
                    GridRow {
                        Text("服务地址")
                        TextField("https://host/dogo/sync", text: $endpoint)
                            .accessibilityLabel("HTTPS 服务地址")
                    }
                    GridRow {
                        Text("配对码")
                        SecureField("一次性配对码", text: $code).accessibilityLabel("一次性配对码")
                    }
                }
                .textFieldStyle(.roundedBorder)
                HStack {
                    if !address.isEmpty && !KnowledgeSyncStatus.accepts(endpoint: address) {
                        Text("请填写 HTTPS 地址，勿附带凭据或查询参数。")
                            .font(.caption).foregroundStyle(Color.statusDanger)
                    }
                    Spacer()
                    Button("配对并启用同步") {
                        let value = code.trimmingCharacters(in: .whitespacesAndNewlines)
                        code = ""
                        submit(.pair(endpoint: address, code: value))
                    }
                    .buttonStyle(SoftPillStyle(tint: .clay))
                    .disabled(!KnowledgeSyncStatus.accepts(endpoint: address)
                              || code.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
        }
    }

    private func device(_ status: KnowledgeSyncStatus) -> some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Toggle("启用经验同步", isOn: Binding(
                        get: { status.enabled },
                        set: { submit(.configure(enabled: $0, projects: status.projects), keepDraft: edited) }
                    ))
                    .toggleStyle(.switch).font(.headline)
                    Spacer()
                    Button("查看共享内容", systemImage: "doc.text.magnifyingglass") { showItems = true }
                        .buttonStyle(SoftPillStyle())
                    Button("立即同步", systemImage: "arrow.triangle.2.circlepath") { submit(.sync) }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(!status.enabled || edited)
                }
                Text("离线时可继续工作，恢复连接后自动补传。关闭后暂停收发和引用其他设备的经验，已同步内容仍保留在服务器。")
                    .font(.callout).foregroundStyle(Color.inkSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                Divider()
                HStack(spacing: 18) {
                    Text("最近同步 \(status.last_sync.map { Date(timeIntervalSince1970: TimeInterval($0)).formatted(date: .abbreviated, time: .standard) } ?? "暂无")")
                    Text("待上传 \(status.pending)")
                    Text("已接收 \(status.received)")
                }
                .font(.callout).monospacedDigit()
                HStack {
                    Text("设备 ID").foregroundStyle(Color.inkSecondary)
                    if let id = status.device_id {
                        Text(verbatim: id).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                        CopyButton(text: id)
                    }
                    Spacer()
                    Button("解除本地绑定…", role: .destructive) { confirmUnlink = true }
                        .buttonStyle(SoftPillStyle(tint: .statusDanger))
                        .disabled(edited)
                }
            }
        }
    }

    private func mapping(_ status: KnowledgeSyncStatus) -> some View {
        let problem = KnowledgeSyncStatus.mappingIssue(projects)
        let missing = Set(projects.keys).subtracting(store.projects.map { String($0.id) })
        return SurfaceCard {
            VStack(alignment: .leading, spacing: 10) {
                SectionHeading(title: "关联项目（可选）",
                               subtitle: "两台电脑上的同一项目使用相同别名，留空只采用通用经验。别名区分大小写，会发送给服务器，仅控制项目采用哪些经验，无法隔离设备访问。")
                if store.projects.isEmpty && missing.isEmpty {
                    Text("创建项目后可在这里关联。").font(.callout).foregroundStyle(Color.inkSecondary)
                }
                ForEach(store.projects) { project in
                    let id = String(project.id)
                    HStack {
                        Text(verbatim: project.name).lineLimit(1)
                        Text("#\(id)").font(.caption).foregroundStyle(Color.inkSecondary)
                        Spacer()
                        TextField("项目别名", text: Binding(
                            get: { projects[id] ?? "" },
                            set: { projects[id] = $0.isEmpty ? nil : $0 }
                        ))
                        .accessibilityLabel("\(project.name) 的同步别名")
                        .textFieldStyle(.roundedBorder).frame(maxWidth: 230)
                    }
                }
                ForEach(missing.sorted(), id: \.self) { id in
                    HStack {
                        Text("本机未找到项目 #\(id)").foregroundStyle(Color.inkSecondary)
                        Text(verbatim: projects[id] ?? "")
                        Spacer()
                        Button("移除关联") { projects[id] = nil }
                    }
                }
                if let problem {
                    Text(problem).font(.callout).foregroundStyle(Color.statusDanger)
                }
                if edited {
                    HStack {
                        Spacer()
                        Button("放弃修改") { projects = status.projects }
                        Button("保存项目关联") { submit(.configure(enabled: status.enabled, projects: projects)) }
                            .buttonStyle(PrimaryPillStyle())
                            .disabled(problem != nil)
                    }
                    .buttonStyle(SoftPillStyle())
                }
            }
        }
    }

    private func submit(_ action: API.SyncAction? = nil, keepDraft: Bool = false) {
        Task { await update(action, keepDraft: keepDraft) }
    }

    private func update(_ action: API.SyncAction?, keepDraft: Bool = false) async {
        guard !busy else { return }
        busy = true
        issue = nil
        defer { busy = false }
        do {
            let result = try await store.api.knowledgeSync(action)
            guard !Task.isCancelled else { return }
            if !keepDraft || !result.paired { projects = result.projects }
            if result.paired {
                code = ""
                endpoint = ""
            }
            status = result
        } catch {
            if Task.isCancelled { return }
            // 配对出错时不回显传输层返回的文本，避免泄漏一次性配对码。
            if case .pair = action {
                issue = "配对未确认。请先刷新设备状态，再核对服务地址并向管理员获取新的配对码。"
            } else {
                issue = error.localizedDescription
            }
        }
    }
}

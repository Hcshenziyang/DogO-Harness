import SwiftUI

/// 只管理本机已发布的调度经验。其他设备的只读副本由「经验同步」展示。
struct ExperienceLibrary: View {
    @EnvironmentObject private var store: Workspace
    @LocalState private var query = ExperienceQuery()
    @LocalState private var page: ExperiencePage?
    @LocalState private var revision = 0
    @LocalState private var loading = true
    @LocalState private var issue: String?
    @LocalState private var editing: Experience?
    @LocalState private var removing: Experience?
    @LocalState private var deleting = false

    private struct Request: Equatable {
        let query: ExperienceQuery
        let revision: Int
    }

    var body: some View {
        Group {
            if let editing {
                ExperienceEditor(item: editing) {
                    self.editing = nil
                    revision += 1
                }
            } else {
                VStack(alignment: .leading, spacing: 12) {
                    filters
                    if let issue {
                        Label(issue, systemImage: "exclamationmark.circle")
                            .font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled)
                    }
                    if let page, !page.items.isEmpty {
                        ScrollView {
                            LazyVStack(spacing: 10) {
                                ForEach(page.items) { item in
                                    ExperienceRow(item: item, edit: { editing = item }, remove: { removing = item })
                                }
                            }
                            .padding(2)
                        }
                        .id(query)
                        .disabled(loading)
                        footer(page)
                    } else if loading || deleting {
                        ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
                    } else if issue == nil {
                        empty
                    } else {
                        Spacer()
                    }
                }
                .disabled(deleting)
                .task(id: Request(query: query, revision: revision)) { await reload(query) }
            }
        }
        .alert("删除这条经验？", isPresented: Binding(
            get: { removing != nil }, set: { if !$0 { removing = nil } }
        ), presenting: removing) { item in
            Button("取消", role: .cancel) {}
            Button("删除", role: .destructive) { delete(item) }
        } message: { item in
            Text(verbatim: "将清除「\(item.topic)」及其历史版本的正文，无法撤销。" +
                 (item.share == nil ? "" : "下次同步时会撤回已共享的版本。"))
        }
    }

    private var filters: some View {
        HStack(spacing: 8) {
            HStack(spacing: 7) {
                Image(systemName: "magnifyingglass").foregroundStyle(Color.inkSecondary)
                TextField("搜索经验、标签或会话", text: $query.text).textFieldStyle(.plain)
                if !query.text.isEmpty {
                    Button("清除搜索", systemImage: "xmark.circle.fill") { query.text = "" }
                        .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(Color.inkSecondary)
                }
            }
            .padding(.horizontal, 9).frame(height: 30)
            .background(Color.surface, in: RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline))
            Picker("范围", selection: $query.project) {
                Text("全部范围").tag("all")
                Text("普通会话").tag("none")
                Text("仅本任务").tag("task")
                Text("全局共享").tag("global")
                if !store.projects.isEmpty {
                    Divider()
                    ForEach(store.projects) { project in
                        Text(verbatim: project.name).tag(String(project.id))
                    }
                }
            }
            .labelsHidden().frame(width: 124)
            Picker("来源", selection: $query.origin) {
                Text("全部来源").tag("")
                Text("任务中记录").tag("foreground")
                Text("任务总结").tag("reflection")
                Text("人工导入").tag("imported")
                Text("人工修订").tag("manual_edit")
            }
            .labelsHidden().frame(width: 106)
            Picker("排序", selection: $query.order) {
                Text("最近更新").tag("recent")
                Text("最早更新").tag("oldest")
                Text("提供最多").tag("recalled")
                Text("采用最多").tag("applied")
            }
            .labelsHidden().frame(width: 105)
            Button("刷新", systemImage: "arrow.clockwise") { revision += 1 }
                .labelStyle(.iconOnly).buttonStyle(ToolbarIconStyle()).disabled(loading).help("刷新经验库")
        }
        .padding(.horizontal, 2)
    }

    private var empty: some View {
        ContentUnavailableView {
            Label(query.filtered ? "没有匹配的经验" : "暂无可用经验",
                  systemImage: query.filtered ? "magnifyingglass" : "books.vertical")
        } description: {
            Text(query.filtered ? "试试其他关键词或筛选条件。" : "这里会显示 DogO 在本机任务中记录的经验。")
        } actions: {
            if query.filtered {
                Button("清除筛选") { query = ExperienceQuery() }.buttonStyle(SoftPillStyle())
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func footer(_ page: ExperiencePage) -> some View {
        HStack {
            if loading { ProgressView().controlSize(.small) }
            Text("共 \(page.total) 条").foregroundStyle(Color.inkSecondary)
            Spacer()
            if page.total > ExperienceQuery.size {
                Text("\(query.offset / ExperienceQuery.size + 1) / \((page.total - 1) / ExperienceQuery.size + 1)")
                    .monospacedDigit().foregroundStyle(Color.inkSecondary)
                Button("上一页") { query.offset -= ExperienceQuery.size }.disabled(query.offset == 0)
                Button("下一页") { query.offset += ExperienceQuery.size }
                    .disabled(query.offset + page.items.count >= page.total)
            }
        }
        .font(.callout).buttonStyle(SoftPillStyle()).disabled(loading)
    }

    private func reload(_ request: ExperienceQuery) async {
        loading = true
        issue = nil
        defer { if !Task.isCancelled { loading = false } }
        do {
            guard request.keyword.unicodeScalars.count <= 128 else { throw Problem(error: "搜索词最多 128 个字符。") }
            if !request.keyword.isEmpty { try await Task.sleep(for: .milliseconds(220)) }
            let result: ExperiencePage = try await store.api.read(request.path)
            try Task.checkCancellation()
            guard request == query else { return }
            if result.items.isEmpty && request.offset > 0 {
                query.offset = max(0, result.total - 1) / ExperienceQuery.size * ExperienceQuery.size
            } else {
                page = result
            }
        } catch {
            if !Task.isCancelled {
                page = nil
                issue = error.localizedDescription
            }
        }
    }

    private func delete(_ item: Experience) {
        guard !loading, !deleting else { return }
        deleting = true
        Task { @MainActor in
            defer { deleting = false }
            do {
                _ = try await store.api.request(item.path, "DELETE", item.identity)
                page = nil
                revision += 1
            } catch {
                page = nil
                issue = error.localizedDescription
            }
        }
    }
}

private struct ExperiencePage: Decodable {
    let total: Int
    let items: [Experience]
}

private struct ExperienceQuery: Hashable {
    static let size = 20
    var offset = 0
    var text = "" { didSet { offset = 0 } }
    var project = "all" { didSet { offset = 0 } }
    var origin = "" { didSet { offset = 0 } }
    var order = "recent" { didSet { offset = 0 } }
    var keyword: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }
    var filtered: Bool { project != "all" || origin != "" || !keyword.isEmpty }
    var path: String {
        let q = keyword.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? ""
        return "supervisor/knowledge?offset=\(offset)&project=\(project)&origin=\(origin)&order=\(order)&q=\(q)"
    }
}

private struct Experience: Decodable, Identifiable {
    let id, version, source_run, recalled, applied: Int
    let task_id: Int?
    let kind, topic, content, origin, conversation_title: String
    let project_name, share: String?
    let tags: [String]
    let updated_at, source_at, expires_at: TimeInterval?

    var path: String { "supervisor/knowledge/\(id)" }
    var identity: [String: Any] { ["source_run": source_run, "version": version] }
    var source: String {
        let name = switch origin {
        case "foreground": "任务中记录"
        case "reflection": "任务总结"
        case "imported": "人工导入"
        case "manual_edit": "人工修订"
        default: "历史经验"
        }
        return "\(name) · \(conversation_title) · #\(source_run)"
    }

    var dateLabel: String {
        guard let timestamp = updated_at ?? source_at else { return "" }
        let date = Date(timeIntervalSince1970: timestamp)
        return (updated_at == nil ? "来源 " : "更新 ") + date.formatted(date: .abbreviated, time: .shortened)
    }
}

private struct ExperienceRow: View {
    let item: Experience
    let edit, remove: () -> Void

    var body: some View {
        SurfaceCard(padding: 13) {
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    Text(verbatim: item.topic).font(.headline).lineLimit(1).help(item.topic)
                    Text(verbatim: item.project_name ?? "普通会话")
                        .font(.caption.weight(.medium)).foregroundStyle(Color.statusInfo)
                        .lineLimit(1).padding(.horizontal, 7).padding(.vertical, 3)
                        .background(Color.statusInfo.opacity(0.09), in: Capsule())
                    if item.task_id != nil {
                        StatusPill(text: "仅本任务", tint: .inkSecondary)
                    } else if let share = item.share {
                        StatusPill(text: share == "global" ? "全局共享" : "项目共享", tint: .statusSuccess)
                    }
                    Spacer(minLength: 4)
                    Button("纠正", systemImage: "pencil", action: edit).buttonStyle(SoftPillStyle())
                    Button("删除", systemImage: "trash", role: .destructive, action: remove)
                        .labelStyle(.iconOnly).buttonStyle(ToolbarIconStyle()).help("删除经验")
                }
                Text(verbatim: item.content).font(.body).lineSpacing(3)
                    .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                HStack(spacing: 8) {
                    Text(verbatim: item.source).lineLimit(1).truncationMode(.middle).help(item.source)
                    Text(verbatim: item.dateLabel).lineLimit(1)
                    Spacer(minLength: 0)
                    Text("提供 \(item.recalled) 次 · 采用 \(item.applied) 次").fixedSize()
                        .help("按当前版本统计已结束的任务。同一次运行只计一次。")
                }
                .font(.caption).foregroundStyle(Color.inkSecondary)
                if !item.tags.isEmpty || item.expires_at != nil {
                    HStack {
                        Text(verbatim: item.tags.joined(separator: " · ")).lineLimit(1)
                        Spacer()
                        if let expiry = item.expires_at {
                            Text("保留至 \(Date(timeIntervalSince1970: expiry).formatted(date: .abbreviated, time: .shortened))")
                        }
                    }
                    .font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }
        }
    }
}

private struct ExperienceEditor: View {
    let item: Experience
    let close: () -> Void
    @EnvironmentObject private var store: Workspace
    @LocalState private var topic: String
    @LocalState private var content: String
    @LocalState private var saving = false
    @LocalState private var issue: String?
    @LocalState private var discard: DiscardRequest?

    init(item: Experience, close: @escaping () -> Void) {
        self.item = item
        self.close = close
        _topic = State(initialValue: item.topic)
        _content = State(initialValue: item.content)
    }

    private var edited: Bool { topic != item.topic || content != item.content }
    private var invalid: Bool {
        topic.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ||
        content.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ||
        topic.unicodeScalars.count > 96 || content.unicodeScalars.count > 800
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("纠正经验").font(.headline)
                Text(verbatim: item.source).font(.callout).foregroundStyle(Color.inkSecondary).lineLimit(1)
                Spacer()
            }
            SurfaceCard {
                VStack(alignment: .leading, spacing: 10) {
                    counter("主题", topic, 96)
                    TextField("主题", text: $topic).textFieldStyle(.roundedBorder)
                    counter("内容", content, 800)
                    TextEditor(text: $content).font(.body).lineSpacing(3).scrollContentBackground(.hidden)
                        .padding(8).frame(minHeight: 110, maxHeight: .infinity)
                        .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 8))
                        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline))
                        .accessibilityLabel("经验内容")
                }
            }
            Text(item.share == nil ? "修改只保存在本机，保留原有使用范围和有效期。" : "新内容仅保存在本机。下次同步时将撤回已共享的旧版本。")
                .font(.callout).foregroundStyle(Color.inkSecondary)
            HStack {
                if let issue { Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled) }
                Spacer()
                Button("取消") { $discard.check(edited, then: close) }.buttonStyle(SoftPillStyle())
                Button("保存修改") { save() }.buttonStyle(PrimaryPillStyle())
                    .keyboardShortcut("s", modifiers: [.command]).disabled(!edited || invalid)
            }
        }
        .disabled(saving)
        .preference(key: EditedForm.self, value: edited)
        .confirmDiscard($discard)
    }

    private func counter(_ title: String, _ text: String, _ limit: Int) -> some View {
        HStack {
            Text(title).fontWeight(.medium)
            Spacer()
            Text("\(text.unicodeScalars.count) / \(limit)").font(.caption.monospacedDigit())
                .foregroundStyle(text.unicodeScalars.count > limit ? Color.statusDanger : Color.inkSecondary)
        }
    }

    private func save() {
        guard edited, !invalid, !saving else { return }
        saving = true
        issue = nil
        Task { @MainActor in
            defer { saving = false }
            do {
                var fields = item.identity
                fields["topic"] = topic
                fields["content"] = content
                _ = try await store.api.request(item.path, "PUT", fields)
                close()
            } catch { issue = error.localizedDescription }
        }
    }
}

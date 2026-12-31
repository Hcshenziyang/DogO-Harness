import SwiftUI

struct ProposalSheet: View {
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Label("改进建议", systemImage: "lightbulb").font(.title2.bold())
                Spacer()
                Button("完成") { dismiss() }.buttonStyle(SoftPillStyle()).keyboardShortcut(.cancelAction)
            }
            Divider().overlay(Color.hairline)
            ProposalSettings()
        }
        .padding(22)
        .frame(width: min(780, (NSScreen.main?.visibleFrame.width ?? 960) - 60),
               height: min(600, (NSScreen.main?.visibleFrame.height ?? 760) - 70))
        .background(Color.paper).foregroundStyle(Color.ink).tint(Color.clay)
    }
}

/// 管理端按需读取跨会话的建议。列表不依赖当前选中的项目或会话。
struct ProposalSettings: View {
    @EnvironmentObject private var store: Workspace
    @LocalState private var query = ProposalQuery()
    @LocalState private var revision = 0
    @LocalState private var inbox: ProposalInbox?
    @LocalState private var loading = true
    @LocalState private var saving: Int?
    @LocalState private var issue: String?
    @LocalState private var source: ImprovementProposal?

    private struct Request: Equatable {
        let query: ProposalQuery
        let revision: Int
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Text("采纳只记录你的决定，不会自动执行。")
                    .font(.callout).foregroundStyle(Color.inkSecondary)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
                Button("刷新", systemImage: "arrow.clockwise") { revision += 1 }
                    .buttonStyle(SoftPillStyle())
                    .disabled(loading || saving != nil)
            }
            filters.disabled(saving != nil)
            if let issue {
                Label(issue, systemImage: "exclamationmark.circle")
                    .foregroundStyle(Color.statusDanger).font(.callout).textSelection(.enabled)
            }
            if let inbox {
                if inbox.items.isEmpty {
                    empty
                } else {
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 10) {
                            ForEach(inbox.items) { item in
                                ProposalRow(item: item, saving: saving == item.id,
                                            inspect: { source = item },
                                            mark: { mark(item, as: $0) })
                            }
                        }
                        .padding(1)
                    }
                    .id(query.path)
                    .disabled(saving != nil || loading)
                    if inbox.total > ProposalQuery.pageSize { pagination(inbox) }
                }
            } else if loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                Spacer()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .task(id: Request(query: query, revision: revision)) { await reload(query) }
        .sheet(item: $source) { item in
            RunHistoryView(api: store.api, conversationID: item.conversation_id,
                           focusedRun: item.source_run, onShowAll: {}, readOnly: true)
                .environmentObject(store)
        }
    }

    private var filters: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                HStack(spacing: 7) {
                    Image(systemName: "magnifyingglass").foregroundStyle(Color.inkSecondary)
                    TextField("搜索建议、项目或会话", text: $query.keyword)
                        .textFieldStyle(.plain)
                    if !query.keyword.isEmpty {
                        Button("清除搜索", systemImage: "xmark.circle.fill") { query.keyword = "" }
                            .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(Color.inkSecondary)
                    }
                }
                .padding(.horizontal, 10).frame(height: 32)
                .background(Color.surface, in: RoundedRectangle(cornerRadius: 8))
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline))
                Picker("建议类型", selection: $query.kind) {
                    Text("全部类型").tag(nil as ImprovementProposal.Kind?)
                    ForEach(ImprovementProposal.Kind.allCases, id: \.self) { kind in
                        Text(kind.title).tag(Optional(kind))
                    }
                }
                .labelsHidden().frame(width: 164)
            }
            HStack(spacing: 7) {
                statusButton(nil)
                ForEach(ImprovementProposal.Status.allCases, id: \.self) { status in
                    statusButton(status)
                }
                Spacer(minLength: 0)
                if loading && inbox != nil { ProgressView().controlSize(.small) }
            }
        }
    }

    private func statusButton(_ status: ImprovementProposal.Status?) -> some View {
        Button {
            query.status = status
        } label: {
            HStack(spacing: 5) {
                Text(status?.title ?? "全部")
                if let inbox {
                    Text(String(inbox.counts.count(status))).monospacedDigit().font(.caption)
                }
            }
        }
        .buttonStyle(SoftPillStyle(active: query.status == status))
        .accessibilityAddTraits(query.status == status ? .isSelected : [])
    }

    private var empty: some View {
        ContentUnavailableView {
            Label(query.filtered ? "没有符合条件的建议" : "暂无改进建议",
                  systemImage: query.filtered ? "magnifyingglass" : "lightbulb")
        } description: {
            Text(query.filtered ? "试试其他关键词或筛选条件。" : "调度 Agent 会在这里提出改进工具和功能的建议。")
        } actions: {
            if query.filtered {
                Button("清除筛选") { query = ProposalQuery() }.buttonStyle(SoftPillStyle())
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func pagination(_ result: ProposalInbox) -> some View {
        HStack(spacing: 10) {
            Text("\(query.offset + 1)–\(query.offset + result.items.count) / \(result.total)")
                .monospacedDigit().foregroundStyle(Color.inkSecondary)
            Spacer()
            Button("上一页") { query.offset -= ProposalQuery.pageSize }
                .disabled(query.offset == 0)
            Button("下一页") { query.offset += ProposalQuery.pageSize }
                .disabled(query.offset + result.items.count >= result.total)
        }
        .font(.callout).buttonStyle(SoftPillStyle()).disabled(loading || saving != nil)
    }

    private func reload(_ query: ProposalQuery) async {
        loading = true
        issue = nil
        defer { if !Task.isCancelled { loading = false } }
        do {
            guard query.text.unicodeScalars.count <= 128 else {
                throw Problem(error: "搜索词最多 128 个字符。")
            }
            if !query.text.isEmpty { try await Task.sleep(for: .milliseconds(240)) }
            let page = try await store.api.proposals(query)
            try Task.checkCancellation()
            guard query == self.query else { return }
            // 改变状态可能使筛选结果的最后一页变空。
            if page.items.isEmpty && query.offset > 0 {
                let size = ProposalQuery.pageSize
                self.query.offset = max(0, page.total - 1) / size * size
            } else {
                inbox = page
            }
        } catch {
            if !Task.isCancelled {
                inbox = nil
                issue = error.localizedDescription
            }
        }
    }

    private func mark(_ item: ImprovementProposal, as status: ImprovementProposal.Status) {
        guard status != item.status, saving == nil, !loading else { return }
        saving = item.id
        issue = nil
        Task {
            defer { saving = nil }
            do {
                try await store.api.markProposal(item, as: status)
                revision += 1
            } catch {
                issue = error.localizedDescription
            }
        }
    }
}

private struct ProposalRow: View {
    let item: ImprovementProposal
    let saving: Bool
    let inspect: () -> Void
    let mark: (ImprovementProposal.Status) -> Void

    private var icon: String {
        switch item.kind {
        case .newTool: "plus.square"
        case .builtin: "wrench.and.screwdriver"
        case .core: "cpu"
        }
    }

    private var tint: Color {
        switch item.status {
        case .pending: .clay
        case .accepted: .statusSuccess
        case .declined: .inkSecondary
        }
    }

    var body: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 9) {
                HStack(spacing: 8) {
                    Label(item.kind.title, systemImage: icon)
                        .foregroundStyle(Color.inkSecondary).font(.caption.weight(.medium))
                    Text("#\(item.id)").foregroundStyle(Color.inkSecondary).font(.caption)
                    Spacer()
                    CopyButton(text: item.topic + "\n" + item.content)
                    if saving { ProgressView().controlSize(.small) }
                    Menu {
                        ForEach(ImprovementProposal.Status.allCases, id: \.self) { status in
                            Button { mark(status) } label: {
                                if status == item.status {
                                    Label(status.title, systemImage: "checkmark")
                                } else {
                                    Text(status.title)
                                }
                            }
                        }
                    } label: {
                        StatusPill(text: item.status.title, tint: tint, icon: "chevron.down")
                    }
                    .tint(tint).menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                    .help("更改评估状态").accessibilityLabel("评估状态，" + item.status.title)
                }
                VStack(alignment: .leading, spacing: 5) {
                    Text(verbatim: item.topic).font(.headline)
                    Text(verbatim: item.content).font(.callout).lineSpacing(3)
                }
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
                HStack(spacing: 8) {
                    Text(verbatim: item.sourceTitle).lineLimit(1).help(item.sourceTitle)
                    Text(Date(timeIntervalSince1970: item.run_at), format: .dateTime.year().month().day().hour().minute())
                        .fixedSize().help("来源任务的开始时间")
                    Spacer(minLength: 0)
                    Button("执行追踪 #\(item.source_run)", systemImage: "arrow.up.right") { inspect() }
                        .buttonStyle(.link).fixedSize()
                }
                .font(.caption).foregroundStyle(Color.inkSecondary)
            }
        }
    }
}

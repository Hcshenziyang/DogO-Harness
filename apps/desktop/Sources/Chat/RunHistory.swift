import SwiftUI

extension RunOutcome {
    var tint: Color {
        switch tone {
        case .success: .statusSuccess
        case .failure: .statusDanger
        case .warning: .statusWarning
        case .neutral: .inkSecondary
        }
    }

    var icon: String {
        switch tone {
        case .success: "checkmark.circle"
        case .failure: "xmark.circle"
        case .warning: "exclamationmark.circle"
        case .neutral: "circle"
        }
    }
}

struct TaskPhaseStatuses: View {
    let task: TaskSnapshot

    var body: some View {
        let execution = task.execution, acceptance = task.acceptanceOutcome, delivery = task.delivery
        if execution != nil || acceptance != nil || delivery != nil {
            VStack(alignment: .leading, spacing: 4) {
                if let execution {
                    Label(execution.label, systemImage: execution.icon).foregroundStyle(execution.tint)
                }
                if let acceptance {
                    Label(task.verification?.details ?? acceptance.label, systemImage: acceptance.icon)
                        .foregroundStyle(acceptance.tint)
                }
                if let delivery {
                    let suffix = task.deliveryRecoveryAction == nil ? "" : " · 可从断点继续"
                    Label(delivery.label + suffix, systemImage: delivery.icon).foregroundStyle(delivery.tint)
                }
            }.font(.caption)
        }
    }
}

struct RunRecoveryActions: View {
    let status: String
    let task: TaskSnapshot?
    let resume: (PermissionMode?) -> Void

    @EnvironmentObject private var store: Workspace
    @LocalState private var open = false
    @LocalState private var selected = PermissionMode.readOnly

    var body: some View {
        if ["paused", "failed", "interrupted"].contains(status), task?.continued_by == nil {
            HStack(spacing: 8) {
                if let task, !task.automatic, task.deliveryRecoveryAction == nil {
                    Button("调整本轮上限") {
                        selected = store.resumeMode(task)
                        open = true
                    }
                    .buttonStyle(SoftPillStyle())
                    .popover(isPresented: $open) {
                        VStack(alignment: .leading, spacing: 12) {
                            Text(task.title).font(.headline)
                            Picker("恢复时权限", selection: $selected) {
                                ForEach(PermissionMode.allCases, id: \.self) { Text($0.title).tag($0) }
                            }
                            if let reason = task.limitReason {
                                Text(verbatim: reason).font(.caption).foregroundStyle(Color.inkSecondary)
                                    .lineLimit(3).help(reason)
                            }
                            Text("仅调整本次恢复的权限，工具限制、调度限制和审批要求仍适用。")
                                .font(.callout).foregroundStyle(Color.inkSecondary)
                            if selected == .full {
                                Text("完全放行可能免审批执行本地命令，访问目录外文件或网络。仅用于可信任务。")
                                    .foregroundStyle(Color.statusDanger).font(.callout)
                            }
                            HStack {
                                Spacer()
                                Button("取消") { open = false }
                                    .buttonStyle(SoftPillStyle())
                                Button("以「\(selected.title)」恢复") { open = false; resume(selected) }
                                    .buttonStyle(PrimaryPillStyle())
                            }
                        }
                        .padding(16).frame(width: 325)
                    }
                }
                Button(task?.deliveryRecoveryAction ?? (status == "paused" ? "恢复执行" : "从断点重试")) { resume(nil) }
                    .buttonStyle(SoftPillStyle(tint: .clay))
            }
        }
    }
}

private struct TaskDetails: View {
    let task: TaskSnapshot
    let policy: URL?
    let successor: Int?

    private var candidate: URL? {
        guard let policy, let name = task.experience?.candidate, name.hasSuffix(".md"),
              !name.contains("/"), !name.hasPrefix(".") else { return nil }
        return policy.deletingLastPathComponent().appendingPathComponent("candidates").appendingPathComponent(name)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(task.title + (task.automatic ? " · 自动触发" : "")).font(.callout.weight(.semibold))
                .foregroundStyle(Color.ink)
            if let source = task.continued_from { Text("续办自运行 #\(source)") }
            if let successor { Text("已由运行 #\(successor) 续办") }
            if task.round > 1 { Text(verbatim: "初始目标 · " + task.goal).lineLimit(3).help(task.goal) }
            if let criteria = task.acceptance {
                Text(verbatim: "验收条件 · " + criteria).textSelection(.enabled)
            }
            TaskPhaseStatuses(task: task)
            if let permission = task.permissionLabel { Text(permission) }
            if let reason = task.limitReason { Text(verbatim: reason).textSelection(.enabled) }
            if let policy = task.policyLabel { Text(verbatim: policy) }
            if let resources = task.resources {
                if let label = resources.inferenceLabel {
                    Text(verbatim: "主执行模型 · " + label)
                }
                if let usage = resources.contextLabel {
                    Text(verbatim: usage).monospacedDigit()
                }
                if let compression = resources.compression, compression.mode != "keep" {
                    Text(verbatim: "压缩策略 · " + compression.label)
                }
            }
            if let reason = task.pause_reason { Text(verbatim: reason).foregroundStyle(Color.statusWarning) }
            if let experience = task.experience {
                Text("调度决策 \(experience.decisions) 次 · 调度与核验请求 \(experience.extra_calls) 次"
                     + (experience.verified_after_intervention ? " · 干预后验证通过" : ""))
                if let candidate {
                    Button("在访达中查看这次复盘建议") { NSWorkspace.shared.activateFileViewerSelecting([candidate]) }
                        .buttonStyle(.link)
                }
            }
        }
        .font(.caption).foregroundStyle(Color.inkSecondary)
        .fixedSize(horizontal: false, vertical: true)
    }
}

/// 与时间线轮询独立。折叠即取消本次加载，记忆变更发布后可手动刷新。
private struct RunLearningView: View {
    let api: API
    let path: String
    @LocalState private var expanded = false
    @LocalState private var revision = 0
    @LocalState private var data: RunLearning?
    @LocalState private var issue: String?

    var body: some View {
        DisclosureGroup("调度经验与改进提议", isExpanded: $expanded) {
            if expanded {
                VStack(alignment: .leading, spacing: 10) {
                    Button("刷新") { revision += 1 }
                        .buttonStyle(.link).disabled(data == nil && issue == nil)
                        .frame(maxWidth: .infinity, alignment: .trailing)
                    if let issue {
                        Text(verbatim: issue).foregroundStyle(Color.statusWarning)
                    } else if let data {
                        details(data)
                    } else {
                        ProgressView().controlSize(.small)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, 6)
                .task(id: revision) {
                    data = nil
                    issue = nil
                    do {
                        let next: RunLearning = try await api.read(path)
                        try Task.checkCancellation()
                        data = next
                    } catch {
                        if !Task.isCancelled { issue = error.localizedDescription }
                    }
                }
            }
        }
        .font(.caption).foregroundStyle(Color.inkSecondary)
        .onChange(of: expanded) { _, open in
            if !open { data = nil; issue = nil }
        }
    }

    @ViewBuilder private func details(_ data: RunLearning) -> some View {
        if data.empty { Text("本轮暂无可见的经验记录。") }
        if let label = data.publicationLabel {
            Text(verbatim: label)
                .foregroundStyle(data.memory_publish == "discarded" ? Color.statusWarning : Color.ink)
        }
        if let decisions = data.decisions, !decisions.isEmpty {
            Text("本轮调度参考").fontWeight(.semibold).foregroundStyle(Color.ink)
            ForEach(decisions.indices, id: \.self) { i in
                let decision = decisions[i]
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: decision.heading).fontWeight(.medium)
                    ForEach(decision.references, id: \.self) { Text(verbatim: $0) }
                    if let reason = decision.reason, !reason.isEmpty { Text(verbatim: reason) }
                }.textSelection(.enabled)
            }
        }
        if let sources = data.sources, !sources.isEmpty {
            Text("本轮采纳的内容").fontWeight(.semibold).foregroundStyle(Color.ink)
            entries(sources)
        }
        if let changes = data.changes, !changes.isEmpty {
            Text("本轮知识变更").fontWeight(.semibold).foregroundStyle(Color.ink)
            entries(changes)
        }
        if let proposals = data.proposals, !proposals.isEmpty {
            Text("工具与核心改进提议").fontWeight(.semibold).foregroundStyle(Color.ink)
            Text("可在执行追踪的「改进建议」中评估，采纳后不会自动执行。")
            entries(proposals)
        }
    }

    private func entries(_ items: [RunLearning.Entry]) -> some View {
        // 保持展开时只在到期点更新本地显示，不为短期记忆轮询服务。
        let now = Date()
        let deadlines = items.compactMap(\.expiry).filter { $0 > now }.sorted()
        return TimelineView(.explicit([now] + deadlines)) { context in
            VStack(alignment: .leading, spacing: 8) {
                ForEach(items.indices, id: \.self) { i in
                    let entry = items[i]
                    let metadata = entry.metadata(at: context.date)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(verbatim: entry.heading).fontWeight(.medium)
                        if !metadata.isEmpty { Text(verbatim: metadata) }
                        if entry.canShowContent(at: context.date) {
                            if let topic = entry.topic, !topic.isEmpty { Text(verbatim: topic).foregroundStyle(Color.ink) }
                            if let content = entry.content, !content.isEmpty { Text(verbatim: content) }
                        }
                    }.textSelection(.enabled)
                }
            }
        }
    }
}

func runStepTitle(_ kind: String, _ name: String) -> String {
    let titles = ["computer_tools": "查询电脑工具", "computer_call": "操作电脑",
                  "computer_list_windows": "查找窗口", "computer_open": "打开应用或网页",
                  "computer_type": "填写文本", "computer_scroll": "滚动窗口", "computer_key": "发送快捷键",
                  "computer_read_window": "读取窗口", "computer_click": "点击窗口控件", "loop_pause": "连续多批无进展，已暂停",
                  "read_file": "读取文件", "edit_file": "编辑文件", "edit_range": "替换段落", "write_file": "写入文件", "load_skill": "载入技能",
                  "search_files": "搜索文件", "web_search": "联网搜索", "run_command": "运行命令", "memory_update": "更新记忆",
                  "read_memory": "读取记忆文档", "write_memory": "保存记忆文档"]
    return kind == "model" ? "模型请求" : Supervision.labels[name] ?? titles[name] ?? name
}

private func elapsed(_ ms: Int) -> String {
    if ms < 1000 { return "\(ms) ms" }
    if ms < 60000 { return String(format: "%.1f s", Double(ms) / 1000) }
    return String(format: "%d:%02d", ms / 60000, (ms / 1000) % 60)
}

/// 重试成功也保留失败尝试，只展示服务端筛过的元数据。
private func attemptSummary(_ item: RunAttempt) -> String {
    let number = item.attempt, cause = item.cause
    var parts = ["第 \(number) 次", cause]
    if let ms = item.elapsed_ms { parts.append("耗时 \(elapsed(ms))") }
    if let info = item.transport {
        if let name = info.protocol { parts.append(name) }
        if let status = info.http_status, !cause.hasPrefix("HTTP ") { parts.append("HTTP \(status)") }
        if let ms = info.headers_ms { parts.append("响应头 \(elapsed(ms))") }
        if let ms = info.first_content_ms { parts.append("首个增量 \(elapsed(ms))") }
        if let ms = info.idle_ms { parts.append("空闲 \(elapsed(ms))") }
        if info.streaming == true, let bytes = info.stream_bytes {
            parts.append("已读 \(bytes) B")
        }
    }
    if item.partial == true { parts.append("已收到部分正文") }
    parts.append(item.retrying == true ? "安排重试" : "不再自动重试")
    return parts.joined(separator: " · ")
}

private extension SavedRun {
    var live: Bool { ["running", "queued", "stopping"].contains(status) }
    var span: Int { steps.map { ($0.offset_ms ?? 0) + ($0.span_ms ?? 0) }.max() ?? 0 }
}

struct RunHistoryView: View {
    let api: API
    let conversationID: Int
    var focusedRun: Int? = nil
    var onShowAll: () -> Void
    var readOnly = false
    var embedded = false
    var onClose: (() -> Void)? = nil
    @EnvironmentObject private var store: Workspace
    @LocalState private var proposals = false
    @LocalState private var history = RunHistory(runs: [])
    private var runs: [SavedRun] { history.runs }
    @LocalState private var issue: String?
    @LocalState private var loading = true

    @Environment(\.dismiss) private var dismiss
    @LocalState private var selectedRun: Int?
    @LocalState private var openSteps = Set<String>()
    private struct OlderPage {
        let steps: [SavedStep]
        let offset: Int
    }
    @LocalState private var previousPages = [Int: OlderPage]()
    @LocalState private var paging = false
    @LocalState private var pagedRuns = false
    private var liveSelection: Int? {
        runs.first { $0.id == selectedRun && $0.live }?.id
    }
    private let pageSize = 40

    private func close() {
        if let onClose { onClose() } else { dismiss() }
    }

    @ViewBuilder private var proposalButton: some View {
        if !readOnly {
            Button("改进建议", systemImage: "lightbulb") { proposals = true }
                .labelStyle(.iconOnly)
                .buttonStyle(ToolbarIconStyle())
                .help("查看所有项目的改进建议")
        }
    }

    @Environment(\.accessibilityReduceMotion) private var reduced
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !embedded {
                HStack {
                    Text(focusedRun == nil ? "会话执行记录" : "执行追踪").font(.title2.bold())
                    if liveSelection != nil {
                        StatusPill(text: "实时更新", tint: .clay, icon: "waveform.path.ecg")
                    } else if focusedRun == nil && !runs.isEmpty {
                        StatusPill(text: "\(runs.count) 次", tint: .inkSecondary)
                    }
                    Spacer()
                    proposalButton
                    Button("完成") { close() }.keyboardShortcut(.cancelAction)
                        .buttonStyle(SoftPillStyle())
                }
            } else {
                HStack {
                    #if DOGO_BRANCHES
                    if store.primary != nil {
                        Text("右栏").font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                    #endif
                    Text(focusedRun == nil ? "会话执行记录" : "执行追踪 #\(focusedRun!)")
                        .font(.headline)
                    if liveSelection != nil {
                        StatusPill(text: "实时", tint: .clay, icon: "waveform.path.ecg")
                    } else if focusedRun == nil && !runs.isEmpty {
                        StatusPill(text: "\(runs.count) 次", tint: .inkSecondary)
                    }
                    Spacer()
                    proposalButton
                    if focusedRun != nil {
                        Button("查看全部") {
                            onShowAll()
                        }
                        .buttonStyle(SoftPillStyle())
                    }
                }
            }

            if loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let issue {
                Text(issue).foregroundStyle(Color.clay).textSelection(.enabled)
                Spacer()
            } else if runs.isEmpty {
                ContentUnavailableView("本会话还没有执行记录", systemImage: "clock")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        ForEach(runs.reversed()) { run in
                            SurfaceCard(padding: 12, radius: 12) {
                                runRow(run)
                            }
                        }
                        if let earlierRun = history.earlier_run {
                            Button("加载更早的回合") { loadEarlierRuns(earlierRun) }
                                .buttonStyle(SoftPillStyle()).disabled(paging)
                        }
                    }
                    .padding(1)
                }
            }
        }
        .sheet(isPresented: $proposals) { ProposalSheet().environmentObject(store) }
        .padding(embedded ? 0 : 22)
        .frame(minWidth: embedded ? nil : 700, idealWidth: embedded ? nil : 850,
               minHeight: embedded ? nil : 460, idealHeight: embedded ? nil : 650)
        .background(Color.paper)
        .font(.callout)
        .task(id: RunHistory.Revision(store.history, focused: focusedRun)) {
            await reloadRuns(focusedRun)
        }
        .task(id: liveSelection) {
            guard let id = liveSelection else { return }
            do {
                while runs.contains(where: { $0.id == id && $0.live }) {
                    try await Task.sleep(for: .seconds(1))
                    guard let prior = runs.first(where: { $0.id == id && $0.live }) else { return }
                    let active = prior.steps.first { ["started", "awaiting_approval"].contains($0.status) }
                    let since = (active ?? prior.steps.last)?.step_id
                    let updated = try await records(id, since: since)
                    try Task.checkCancellation()
                    guard selectedRun == id, let update = updated.runs.first(where: { $0.id == id }),
                          let index = runs.firstIndex(where: { $0.id == id }) else { return }
                    // 等待审批和执行期间，即使状态不变，服务端也会更新耗时。
                    let run = prior.merging(update, since: since, limit: pageSize)
                    if prior != run && runs[index] == prior { history.runs[index] = run }
                }
            } catch {
                if !Task.isCancelled { issue = error.localizedDescription }
            }
        }
    }

    private func reloadRuns(_ runID: Int?) async {
        loading = runs.isEmpty
        do {
            let page = try await records(runID)
            try Task.checkCancellation()
            selectedRun = history.refresh(page, selected: selectedRun, paged: pagedRuns)
            issue = nil
        } catch {
            guard !Task.isCancelled else { return }
            issue = error.localizedDescription
        }
        loading = false
    }

    private func loadEarlierRuns(_ cursor: Int) {
        guard !paging else { return }
        paging = true
        Task {
            defer { paging = false }
            do {
                let page = try await records(nil, beforeRun: cursor)
                guard history.earlier_run == cursor, runs.first?.id == cursor else { return }
                history.runs.insert(contentsOf: page.runs, at: 0)
                history.earlier_run = page.earlier_run
                pagedRuns = true
            } catch { if history.earlier_run == cursor { issue = error.localizedDescription } }
        }
    }

    private func records(_ id: Int?, before: Int? = nil, since: Int? = nil, beforeRun: Int? = nil) async throws -> RunHistory {
        var query = "?limit=\(pageSize)"
        if let beforeRun { query += "&before_run=\(beforeRun)" }
        if let id { query += "&run_id=\(id)" }
        if let before { query += "&before=\(before)" }
        if let since { query += "&since=\(since)" }
        return try await api.read("conversations/\(conversationID)/runs" + query)
    }

    private func earlier(_ run: SavedRun) {
        guard !paging, let first = (previousPages[run.id]?.steps.first ?? run.steps.first)?.step_id else { return }
        let end = previousPages[run.id]?.offset ?? ((run.stats?.count ?? run.steps.count) - run.steps.count)
        paging = true
        Task {
            defer { paging = false }
            do {
                let page = try await records(run.id, before: first)
                guard selectedRun == run.id, let steps = page.runs.first?.steps else { return }
                // 历史页只保留一页，序号以请求时的游标为准，不随新步骤漂移。
                previousPages[run.id] = OlderPage(steps: steps, offset: max(0, end - steps.count))
            } catch { issue = error.localizedDescription }
        }
    }

    private func arrow(_ open: Bool) -> some View {
        Image(systemName: "chevron.right").font(.caption.bold()).foregroundStyle(Color.inkSecondary)
            .rotationEffect(.degrees(open ? 90 : 0))
    }

    private func badge(_ status: String, outcome: RunOutcome? = nil, prefix: String = "") -> StatusPill {
        if let outcome { return StatusPill(text: outcome.label, tint: outcome.tint) }
        let ok = ["succeeded", "completed"].contains(status)
        let problem = ["failed", "unknown", "interrupted"].contains(status)
        let active = ["running", "started", "awaiting_approval"].contains(status)
        let tint: Color = ok ? .statusSuccess : problem ? .statusDanger : active ? .clay : .inkSecondary
        return StatusPill(text: prefix + runStatusLabel(status), tint: tint)
    }

    private func runRow(_ run: SavedRun) -> some View {
        let open = selectedRun == run.id
        // 旧页的暂停记录可能早于本轮的续办决定，新进度可以补齐它的关联。
        let successor = run.task?.continued_by ?? (run.status == "paused" ? store.history?.successor(of: run.id) : nil)
        let span = run.span
        let usage = run.steps.compactMap(\.usage)
        let total = run.stats?.tokens ?? usage.reduce(0) { $0 + $1.tokens }
        let count = run.stats?.count ?? run.steps.count
        let displayed = previousPages[run.id]?.steps ?? run.steps
        let offset = previousPages[run.id]?.offset ?? max(0, count - displayed.count)
        return VStack(alignment: .leading, spacing: 10) {
            Button {
                withAnimation(Motion.disclosure.animation(reduced: reduced)) { selectedRun = open ? nil : run.id }
            } label: {
                HStack(spacing: 10) {
                    arrow(open)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(run.message).fontWeight(.medium).lineLimit(open ? 3 : 1).help(run.message)
                        HStack(spacing: 8) {
                            Text("#\(run.id)  ·  \(count) 步")
                            if span > 0 { Text(elapsed(span)) }
                            if total > 0 {
                                Text(((run.stats?.estimated ?? usage.contains(where: \.estimated)) ? "约 " : "") + "\(total) tokens")
                            }
                        }.font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                    }
                    Spacer()
                    VStack(alignment: .trailing, spacing: 3) {
                        if successor != nil {
                            StatusPill(text: "已续办", tint: .statusInfo)
                        } else {
                            badge(run.task?.status ?? run.status, prefix: run.task == nil ? "" : "任务 · ")
                        }
                        if let delivery = run.task?.delivery {
                            StatusPill(text: delivery.label, tint: delivery.tint)
                        }
                    }
                }.contentShape(Rectangle())
            }.buttonStyle(.plain)

            if open {
                if let task = run.task {
                    TaskDetails(task: task, policy: api.pipe?.policyURL, successor: successor)
                    if task.supervisor_enabled == true {
                        let path = "conversations/\(conversationID)/runs/\(run.id)/learning"
                        RunLearningView(api: api, path: path).id(path)
                    }
                    Divider()
                }
                #if DOGO_BRANCHES
                if !readOnly && run.has_changes == true && !run.live {
                    CheckpointButton(api: api, chat: conversationID, run: run.id)
                }
                #endif
                if run.live, let latest = run.steps.last(where: { ["started", "awaiting_approval"].contains($0.status) }) {
                    Label("\(latest.workspaceOperation ?? runStepTitle(latest.kind, latest.name)) · \(runStatusLabel(latest.status))", systemImage: "scope")
                        .foregroundStyle(Color.clay)
                }
                HStack(spacing: 10) {
                    Label("模型", systemImage: "circle.fill").foregroundStyle(Color.indigo)
                    Label("工具", systemImage: "circle.fill").foregroundStyle(Color.teal)
                    Label("等待", systemImage: "circle.fill").foregroundStyle(Color.orange)
                    Spacer()
                    Text("从首步开始 · 含等待时间").foregroundStyle(Color.inkSecondary)
                }.font(.caption2)

                if let stats = run.stats {
                    Text(stats.callSummary)
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                    Text("输入 \(stats.input) · 缓存命中 \(stats.cached) · 输出 \(stats.output)")
                        .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                    if stats.loop_pause {
                        Label("曾因连续多批无进展自动暂停",
                              systemImage: "exclamationmark.triangle").font(.caption).foregroundStyle(Color.statusWarning)
                    }
                }
                HStack {
                    if offset > 0 {
                        Button("加载更早的步骤") { earlier(run) }.buttonStyle(SoftPillStyle()).disabled(paging)
                    }
                    if previousPages[run.id] != nil {
                        Button("回到最新") { previousPages[run.id] = nil }.buttonStyle(SoftPillStyle()).disabled(paging)
                    }
                }
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(displayed.enumerated()), id: \.element.step_id) { index, step in
                        stepRow(step, run: run.id, number: offset + index + 1, span: span,
                                key: "\(run.id)-\(step.step_id ?? index)")
                    }
                }
                .padding(.horizontal, 10)
                .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))

                actions(run)
            }
        }
    }

    private func stepRow(_ step: SavedStep, run: Int, number: Int, span: Int, key: String) -> some View {
        let title = step.workspaceOperation ?? runStepTitle(step.kind, step.name)
        let outcome = step.outcome
        let open = Binding(
            get: { openSteps.contains(key) },
            set: { if $0 { openSteps.insert(key) } else { openSteps.remove(key) } }
        )
        return RowDisclosure(expanded: open) {
            if embedded {
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 6) {
                        Text("\(number)").font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary).frame(width: 18, alignment: .leading)
                        Text(title).fontWeight(.medium).lineLimit(1)
                        Spacer()
                        Text((step.span_ms ?? step.duration_ms).map(elapsed) ?? "—")
                            .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                        badge(step.status, outcome: outcome)
                    }
                    timeline(step, span: span, outcome: outcome).padding(.leading, 24)
                }
            } else {
                HStack(spacing: 8) {
                    Text("\(number)").font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary).frame(width: 24)
                    Text(title).fontWeight(.medium).lineLimit(1).frame(width: 116, alignment: .leading).help(title)
                    timeline(step, span: span, outcome: outcome)
                    Text((step.span_ms ?? step.duration_ms).map(elapsed) ?? "—")
                        .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary).frame(width: 64, alignment: .trailing)
                    badge(step.status, outcome: outcome).frame(width: 108, alignment: .trailing)
                }
            }
        } content: {
            VStack(alignment: .leading, spacing: 6) {
                if step.workspaceOperation == nil {
                    Text(verbatim: step.name).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary)
                }
                if let offset = step.offset_ms {
                    let wait = step.wait_ms ?? (step.status == "awaiting_approval" ? step.span_ms ?? 0 : 0)
                    Text("开始 +\(elapsed(offset)) · 等待 \(elapsed(wait)) · 执行 \(elapsed(step.duration_ms ?? max(0, (step.span_ms ?? 0) - wait)))")
                        .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                }
                if let id = step.call_id { Text(verbatim: id).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary) }
                if let usage = step.usage {
                    let bill = usage.usd.map { String(format: " · 预计 $%.6f", $0) } ?? ""
                    let retry = usage.retries == 0 ? "" : " · 重试 \(usage.retries) 次"
                    let model = store.models.first { $0.id == usage.model }?.sourcedName ?? usage.model
                    Text("实际模型 · \(model) · 合计\(usage.estimated ? "约 " : " ")\(usage.tokens) tokens\(bill)\(retry)")
                        .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                }
                if let input = step.reportedInputLabel {
                    Text(verbatim: input).font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                }
                if let detail = describe(step) { Text(verbatim: detail).foregroundStyle(Color.inkSecondary) }
                if let result = step.result, !result.isEmpty {
                    StepOutput(name: step.name, text: result)
                } else if step.workspaceOperation == nil, let id = step.step_id, let size = step.result_bytes {
                    PagedStepOutput(api: api, name: step.name, size: size,
                        path: "conversations/\(conversationID)/runs/\(run)/steps/\(id)/result")
                }
            }.textSelection(.enabled).padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading)
        }.padding(.vertical, 7)
    }

    /// 所有行共用时间轴，重叠的横条代表并行执行。橙色部分为审批等待。
    private func timeline(_ step: SavedStep, span: Int, outcome: RunOutcome?) -> some View {
        GeometryReader { proxy in
            let width = max(0, proxy.size.width)
            let scale = width / CGFloat(max(1, span))
            let offset = min(max(0, width - 3), CGFloat(max(0, step.offset_ms ?? 0)) * scale)
            let length = min(width - offset, max(3, CGFloat(step.span_ms ?? 0) * scale))
            let waiting = step.status == "awaiting_approval"
            let wait = waiting ? length : min(length, CGFloat(max(0, step.wait_ms ?? 0)) * scale)
            let failed = ["failed", "interrupted", "unknown"].contains(step.status) || outcome?.tone == .failure
            ZStack(alignment: .leading) {
                Capsule().fill(Color.secondary.opacity(0.11))
                if step.offset_ms != nil && step.span_ms != nil {
                    Capsule().fill(failed ? Color.statusDanger : step.isModelRequest ? Color.indigo : Color.teal)
                        .frame(width: length).offset(x: offset)
                    Capsule().fill(Color.orange).frame(width: wait).offset(x: offset)
                }
            }
        }.frame(height: 6).accessibilityHidden(true)
    }

    @ViewBuilder private func actions(_ run: SavedRun) -> some View {
        if let error = run.error, run.status != "paused" {
            Text(error).foregroundStyle(Color.clay).textSelection(.enabled)
        }
        if run.stats?.unknown == true || run.steps.contains(where: { $0.status == "unknown" }) {
            Text("有操作结果未知。请核对文件和执行记录，系统不会自动重放。")
        } else if run.detached == true {
            Text("此记录来自移动前的会话，仅供查看。")
        } else if !readOnly && store.active?.archived != true && run.task?.continued_by == nil
                    && store.history?.pausedRun(run.id)?.resumable != false
                    && store.history?.successor(of: run.id) == nil {
            RunRecoveryActions(status: run.status, task: run.task) { permission in
                Task {
                    await store.control(run.id, action: "resume", permission: permission, conversation: conversationID)
                    close()
                }
            }
            .disabled(!store.canResumeRun(run.id))
        }
    }

    private func describe(_ step: SavedStep) -> String? {
        guard let detail = step.detail else { return nil }
        if let control = step.controlDetail { return control }
        guard let data = detail.fields else { return step.webSearchSummary ?? detail.text }
        if step.name == "supervisor_merge", let jobs = data.jobs, let count = data.files {
            return "合并分工 " + jobs.joined(separator: "、") + " · \(count) 个文件"
        }
        if step.kind == "model" {
            var lines = [String]()
            if let summary = data.resources?.summary, !summary.isEmpty { lines.append(summary) }
            var request = [String]()
            if let bytes = data.input_bytes { request.append(bytes < 1024 ? "请求 \(bytes) B" : "请求约 \(bytes / 1024) KiB") }
            if let count = data.omitted, count > 0 { request.append("省略 \(count) 条历史记录") }
            if let label = data.compactedBatchLabel { request.append(label) }
            if let total = data.toolResultTotal { request.append(total) }
            if !request.isEmpty { lines.append(request.joined(separator: " · ")) }
            lines += (data.attempt_errors ?? []).map(attemptSummary)
            return lines.joined(separator: "\n")
        }
        var policyLine = data.staged == true ? "隔离副本 · 是否合并请查看并行分工结果\n" : ""
        if let policy = data.policy, let rule = policy.rule {
            let confirmation = data.approval == "manual" ? "已批准一次" : step.status == "awaiting_approval" ? "等待批准" : "未执行"
            let action = ["allow": "按原权限执行", "deny": "已拒绝", "ask": confirmation][policy.action ?? ""] ?? ""
            policyLine += "工具策略 · " + rule + " · " + action + "\n"
        }
        if let summary = step.webSearchSummary { return policyLine + summary }
        if let path = data.path {
            return policyLine + [data.root, path].compactMap { $0 }.joined(separator: "/")
        }
        if let command = data.command {
            let mode = ["automatic": "自动放行", "manual": "手动批准"][data.approval ?? ""] ?? "未批准"
            let scope = ExecutionSettings.scopeLabel(data.scope ?? "")
            let wait = step.wait_ms.map { " · 等待 \($0) ms" } ?? ""
            return policyLine + "\(mode) \(scope)\(wait) · \(data.cwd ?? "")\n\(command)"
        }
        if !policyLine.isEmpty { return policyLine + (data.name ?? "") }
        return detail.text
    }
}

func runStatusLabel(_ status: String) -> String {
    switch status {
    case "paused": return "已暂停"
    case "queued": return "排队中"
    case "running", "started": return "执行中"
    case "awaiting_approval": return "等待审批"
    case "not_executed": return "未执行"
    case "stopping": return "正在停止"
    case "cancelled": return "已取消"
    case "succeeded", "completed": return "已完成"
    case "unknown": return "已中断，结果未知"
    case "interrupted": return "已中断"
    case "failed": return "失败"
    case "scheduled": return "待触发"
    case "error": return "调度失败"
    default: return status
    }
}

private struct StepOutput: View {
    let name: String
    let text: String
    var body: some View {
        if ["write_file", "edit_file", "edit_range"].contains(name),
           let preview = try? JSONDecoder().decode(ChangePreview.self, from: Data(text.utf8)) {
            ChangePreviewView(change: preview)
        } else {
            ScrollView {
                Text(verbatim: Supervision.summary(name: name, result: text) ?? text).font(.caption.monospaced()).frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 160).padding(8).background(Color.surface, in: RoundedRectangle(cornerRadius: 6))
            .overlay(RoundedRectangle(cornerRadius: 6).stroke(Color.hairline, lineWidth: 1))
        }
    }
}

/// 展开步骤才读出结果。仅保留当前段正文，返回时按已知的 UTF-8 边界重读。
private struct PagedStepOutput: View {
    let api: API
    let name: String
    let size: Int
    let path: String
    @LocalState private var offsets = [0]
    @LocalState private var page: StepResultPage?
    @LocalState private var issue: String?

    var body: some View {
        let offset = offsets.last ?? 0
        VStack(alignment: .leading) {
            if let page {
                StepOutput(name: name, text: page.text).id(offset)
                if offsets.count > 1 || page.next != nil {
                    HStack {
                        Button("上一段") { offsets.removeLast() }.buttonStyle(SoftPillStyle()).disabled(offsets.count == 1)
                        Text("第 \(offsets.count) 段 · 共 \(size.formatted()) 字节")
                        Button("下一段") { if let next = page.next { offsets.append(next) } }
                            .buttonStyle(SoftPillStyle())
                            .disabled(page.next == nil)
                    }.font(.caption)
                }
            } else if let issue { Text(issue).foregroundStyle(Color.clay) }
            else { ProgressView().controlSize(.small) }
        }
        .task(id: offset) {
            page = nil
            issue = nil
            do {
                let result: StepResultPage = try await api.read(path + "?offset=\(offset)")
                try Task.checkCancellation()
                guard result.total == size else { throw Problem(error: "执行结果已变化，请重新打开记录") }
                page = result
            } catch { if !Task.isCancelled { issue = error.localizedDescription } }
        }
    }
}

private struct ChangePreview: Decodable {
    let summary: String, first_line: Int, before: String, after: String, truncated: Bool, created: Bool
}

private struct ChangePreviewView: View {
    let change: ChangePreview
    @LocalState private var expanded = false
    var body: some View {
        RowDisclosure(expanded: $expanded) {
            Text((change.created ? "新建文件" : "变更区域 · 第 \(change.first_line) 行起") + " · " + change.summary)
        } content: {
            VStack(alignment: .leading, spacing: 2) {
                if change.before.isEmpty && change.after.isEmpty { Text("无文本差异") }
                block(change.before, sign: "−", color: .statusDanger)
                block(change.after, sign: "+", color: .statusSuccess)
                if change.truncated { Text("预览已截断，请打开工作目录核对完整变更。").foregroundStyle(Color.inkSecondary) }
            }.textSelection(.enabled)
        }
    }

    @ViewBuilder private func block(_ value: String, sign: String, color: Color) -> some View {
        if !value.isEmpty {
            let lines = value.split(separator: "\n", omittingEmptySubsequences: false)
            let count = lines.count - (value.hasSuffix("\n") ? 1 : 0)
            Text(verbatim: lines.prefix(count).map { sign + " " + $0 }.joined(separator: "\n"))
                .font(.system(size: 12, design: .monospaced)).frame(maxWidth: .infinity, alignment: .leading)
                .padding(6).background(color.opacity(0.10), in: RoundedRectangle(cornerRadius: 5))
        }
    }
}

import SwiftUI

/// 会话执行记录和协作卡共用操作。主动停止后，用户直接在会话里发送下一条消息。
struct RunRecoveryActions: View {
    let status: String
    let resume: () -> Void

    var body: some View {
        if status == "paused" {
            Button("恢复执行", action: resume)
                .buttonStyle(SoftPillStyle(tint: .clay))
        } else if status == "failed" || status == "interrupted" {
            Button("重试", action: resume)
                .buttonStyle(SoftPillStyle(tint: .clay))
        }
    }
}

func runStepTitle(_ kind: String, _ name: String) -> String {
    let titles = ["computer_tools": "查询电脑工具", "computer_call": "操作电脑",
                  "computer_list_windows": "查找窗口", "computer_open": "打开应用或网页",
                  "computer_type": "填写文本", "computer_scroll": "滚动窗口", "computer_key": "发送快捷键",
                  "computer_read_window": "读取窗口", "computer_click": "点击窗口控件", "loop_pause": "自动暂停", "replan": "重新规划",
                  "check_output": "交付检查", "skill_workflow": "技能流程", "workflow_stage": "协作任务", "merge_group": "合并副本", "publish_files": "写回工作目录",
                  "plan_tasks": "自动拆分", "review_changes": "审查裁决", "select_changes": "人工选择改动",
                  "summary_blocked": "汇总时拦截额外操作", "revise_and_review": "返工并复审",
                  "read_file": "读取文件", "edit_file": "编辑文件", "edit_range": "替换段落", "write_file": "写入文件", "load_skill": "载入技能",
                  "search_files": "搜索文件", "run_command": "运行命令", "delegate_task": "委派任务", "memory_update": "更新记忆",
                  "read_memory": "读取记忆文档", "write_memory": "保存记忆文档"]
    return kind == "model" ? "模型请求" : titles[name] ?? name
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
    let children: [Chat]
    var focusedRun: Int? = nil
    var onShowAll: () -> Void
    var embedded = false
    var onClose: (() -> Void)? = nil
    @EnvironmentObject private var store: Workspace
    @LocalState private var runs: [SavedRun] = []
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
    @LocalState private var earlierRun: Int?
    private let pageSize = 40

    private func close() {
        if let onClose { onClose() } else { dismiss() }
    }

    @Environment(\.accessibilityReduceMotion) private var reduced
    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !embedded {
                HStack {
                    Text(focusedRun == nil ? "会话执行记录" : "执行追踪").font(.title2.bold())
                    if runs.contains(where: { $0.id == selectedRun && $0.live }) {
                        StatusPill(text: "实时更新", tint: .clay, icon: "waveform.path.ecg")
                    } else if focusedRun == nil && !runs.isEmpty {
                        StatusPill(text: "\(runs.count) 次", tint: .inkSecondary)
                    }
                    Spacer()
                    Button("完成") { close() }.keyboardShortcut(.cancelAction)
                }
            } else {
                HStack {
                    Text(focusedRun == nil ? "会话执行记录" : "执行追踪 #\(focusedRun!)")
                        .font(.headline)
                    if runs.contains(where: { $0.id == selectedRun && $0.live }) {
                        StatusPill(text: "实时", tint: .clay, icon: "waveform.path.ecg")
                    } else if focusedRun == nil && !runs.isEmpty {
                        StatusPill(text: "\(runs.count) 次", tint: .inkSecondary)
                    }
                    Spacer()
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
                        if let earlierRun {
                            Button("加载更早的回合") { loadEarlierRuns(earlierRun) }
                                .buttonStyle(SoftPillStyle()).disabled(paging)
                        }
                    }
                    .padding(1)
                }
            }
        }
        .padding(embedded ? 0 : 22)
        .frame(minWidth: embedded ? nil : 700, idealWidth: embedded ? nil : 850,
               minHeight: embedded ? nil : 460, idealHeight: embedded ? nil : 650)
        .background(Color.paper)
        .font(.callout)
        .task(id: "\(conversationID)-\(focusedRun ?? 0)") {
            await reloadRuns(focusedRun)
        }
        .task(id: selectedRun) {
            guard let id = selectedRun else { return }
            do {
                while runs.contains(where: { $0.id == id && $0.live }) {
                    try await Task.sleep(for: .seconds(1))
                    guard let prior = runs.first(where: { $0.id == id }) else { return }
                    let active = prior.steps.first { ["started", "awaiting_approval"].contains($0.status) }
                    let since = (active ?? prior.steps.last)?.step_id
                    let updated = try await records(id, since: since)
                    try Task.checkCancellation()
                    guard selectedRun == id, var run = updated.runs.first(where: { $0.id == id }),
                          let index = runs.firstIndex(where: { $0.id == id }) else { return }
                    // 已完成的前缀保持不动，增量包含上一次仍在执行的步骤。
                    if let since, run.steps.first?.step_id == since {
                        let prefix = prior.steps.prefix { ($0.step_id ?? 0) < since }
                        run.steps = Array((Array(prefix) + run.steps).suffix(pageSize))
                    }
                    if prior.status != run.status || prior.stats?.count != run.stats?.count ||
                        prior.steps.map(\.status) != run.steps.map(\.status) ||
                        prior.stats?.tokens != run.stats?.tokens {
                        runs[index] = run
                    }
                }
            } catch {
                if !Task.isCancelled { issue = error.localizedDescription }
            }
        }
    }

    private func reloadRuns(_ runID: Int?) async {
        loading = runs.isEmpty
        do {
            let history = try await records(runID)
            try Task.checkCancellation()
            previousPages.removeAll()
            runs = history.runs
            earlierRun = history.earlier_run
            selectedRun = runs.last?.id
            issue = nil
        } catch {
            if !Task.isCancelled { issue = error.localizedDescription }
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
                guard earlierRun == cursor, runs.first?.id == cursor else { return }
                runs.insert(contentsOf: page.runs, at: 0)
                earlierRun = page.earlier_run
            } catch { if earlierRun == cursor { issue = error.localizedDescription } }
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

    private func badge(_ status: String) -> some View {
        let ok = ["succeeded", "completed"].contains(status)
        let problem = ["failed", "unknown", "interrupted"].contains(status)
        let active = ["running", "started", "awaiting_approval"].contains(status)
        let tint: Color = ok ? .statusSuccess : problem ? .statusDanger : active ? .clay : .inkSecondary
        return StatusPill(text: runStatusLabel(status), tint: tint)
    }

    private func runRow(_ run: SavedRun) -> some View {
        let open = selectedRun == run.id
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
                    badge(run.status)
                }.contentShape(Rectangle())
            }.buttonStyle(.plain)

            if open {
                #if DOGO_BRANCHES
                if run.has_changes == true && !run.live {
                    CheckpointButton(api: api, chat: conversationID, run: run.id)
                }
                #endif
                if run.steps.contains(where: { $0.name == "workflow_stage" }) {
                    Text("协作未构建，保留历史记录。").font(.caption)
                }
                if run.live, let latest = run.steps.last(where: { ["started", "awaiting_approval"].contains($0.status) }) {
                    Label("\(runStepTitle(latest.kind, latest.name)) · \(runStatusLabel(latest.status))", systemImage: "scope")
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
                    Text("模型 \(stats.calls) 次 · 输入 \(stats.input) · 缓存命中 \(stats.cached) · 输出 \(stats.output)")
                        .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                    if stats.loop_pause || stats.replan || stats.calls >= 60 || stats.tokens >= 1_000_000 {
                        Label(stats.loop_pause ? "曾因重复读取自动暂停" : stats.replan ? "已触发停滞保护" : "长任务，请核对进度和消耗",
                              systemImage: "exclamationmark.triangle").font(.caption).foregroundStyle(Color.statusWarning)
                    }
                }
                HStack {
                    if offset > 0 {
                        Button("加载更早的步骤") { earlier(run) }.disabled(paging)
                    }
                    if previousPages[run.id] != nil {
                        Button("回到最新") { previousPages[run.id] = nil }.disabled(paging)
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
        let agent = step.worker_name ?? store.agentName(step.agent_id) ?? "助手"
        let title = runStepTitle(step.kind, step.name)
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
                        Text("· " + agent).font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                        Spacer()
                        Text((step.span_ms ?? step.duration_ms).map(elapsed) ?? "—")
                            .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                        badge(step.status)
                    }
                    timeline(step, span: span).padding(.leading, 24)
                }
            } else {
                HStack(spacing: 8) {
                    Text("\(number)").font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary).frame(width: 24)
                    Text(title).fontWeight(.medium).lineLimit(1).frame(width: 116, alignment: .leading).help(title)
                    Text(agent).foregroundStyle(Color.inkSecondary).lineLimit(1).frame(width: 88, alignment: .leading).help(agent)
                    timeline(step, span: span)
                    Text((step.span_ms ?? step.duration_ms).map(elapsed) ?? "—")
                        .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary).frame(width: 64, alignment: .trailing)
                    badge(step.status).frame(width: 108, alignment: .trailing)
                }
            }
        } content: {
            VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: step.name).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary)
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
                    Text("\(model) · \(usage.estimated ? "约 " : "")\(usage.tokens) tokens\(bill)\(retry)")
                        .font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                }
                if let detail = describe(step) { Text(verbatim: detail).foregroundStyle(Color.inkSecondary) }
                if let result = step.result, !result.isEmpty {
                    StepOutput(name: step.name, text: result)
                } else if let id = step.step_id, let size = step.result_bytes {
                    PagedStepOutput(api: api, name: step.name, size: size,
                        path: "conversations/\(conversationID)/runs/\(run)/steps/\(id)/result")
                }
                if ["workflow_stage", "delegate_task"].contains(step.name),
                   let child = children.first(where: { $0.parent_call_id == step.call_id }) {
                    ChildResult(api: api, id: child.id)
                }
            }.textSelection(.enabled).padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading)
        }.padding(.vertical, 7)
    }

    /// 所有行共用时间轴，重叠的横条代表并行执行。橙色部分为审批等待。
    private func timeline(_ step: SavedStep, span: Int) -> some View {
        GeometryReader { proxy in
            let width = max(0, proxy.size.width)
            let scale = width / CGFloat(max(1, span))
            let offset = min(max(0, width - 3), CGFloat(max(0, step.offset_ms ?? 0)) * scale)
            let length = min(width - offset, max(3, CGFloat(step.span_ms ?? 0) * scale))
            let waiting = step.status == "awaiting_approval"
            let wait = waiting ? length : min(length, CGFloat(max(0, step.wait_ms ?? 0)) * scale)
            let failed = ["failed", "interrupted", "unknown"].contains(step.status)
            ZStack(alignment: .leading) {
                Capsule().fill(Color.secondary.opacity(0.11))
                if step.offset_ms != nil && step.span_ms != nil {
                    Capsule().fill(failed ? Color.statusDanger : step.kind == "model" ? Color.indigo : Color.teal)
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
        let collaborative = run.stats?.collaborative ?? run.steps.contains { ["workflow_stage", "plan_tasks", "merge_group", "skill_workflow"].contains($0.name) }
        if run.stats?.unknown == true || run.steps.contains(where: { $0.status == "unknown" }) {
            Text("有操作结果未知。请核对文件和执行记录，系统不会自动重放。")
        } else if run.detached == true {
            Text("此记录来自移动前的会话，仅供查看。")
        } else if store.active?.archived != true && !collaborative {
            RunRecoveryActions(status: run.status) {
                Task { await store.control(run.id, action: "resume"); close() }
            }
        }
    }

    private func describe(_ step: SavedStep) -> String? {
        guard let detail = step.detail else { return nil }
        guard let data = detail.fields else { return detail.text }
        if step.kind == "model" {
            let effort = "思考 " + effortName(data.effort ?? "")
            let size = (data.input_bytes ?? 0) / 1024
            let omitted = data.omitted ?? 0
            let summary = "\(effort) · 约 \(size) KiB" + (omitted > 0 ? " · 本次省略 \(omitted) 条历史记录" : "")
            let errors = data.attempt_errors ?? []
            return ([summary] + errors.map(attemptSummary)).joined(separator: "\n")
        }
        if step.name == "workflow_stage" {
            let mode = data.read_only == true ? "只读" : "按授权执行"
            let count = data.parallel_count ?? 1
            let group = data.group ?? 1
            let parallel = count > 1 ? " · \(count) 项并行" : ""
            return "第 \(group) 组 · 任务 \(data.stage ?? 0)\(parallel) · \(mode) · \(data.task ?? "")"
        }
        var policyLine = ""
        if let policy = data.policy, let rule = policy.rule {
            let confirmation = data.approval == "manual" ? "已批准一次" : step.status == "awaiting_approval" ? "等待批准" : "未执行"
            let action = ["allow": "按原权限执行", "deny": "已拒绝", "ask": confirmation][policy.action ?? ""] ?? ""
            policyLine = "工具策略 · " + rule + " · " + action + "\n"
        }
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
                Text(verbatim: text).font(.caption.monospaced()).frame(maxWidth: .infinity, alignment: .leading)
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
                        Button("上一段") { offsets.removeLast() }.disabled(offsets.count == 1)
                        Text("第 \(offsets.count) 段 · 共 \(size.formatted()) 字节")
                        Button("下一段") { if let next = page.next { offsets.append(next) } }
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

struct ChildResult: View {
    let api: API
    let id: Int
    @LocalState private var expanded = false
    @LocalState private var messages: [Message]?
    @LocalState private var earlier: Int?
    @LocalState private var paging = false
    @LocalState private var issue: String?
    var body: some View {
        RowDisclosure(expanded: $expanded) {
            Text("查看交接内容")
        } content: {
            if let messages {
                if let earlier {
                    Button("加载更早的交接内容") { Task { await load(before: earlier) } }.disabled(paging)
                }
                if let issue { Text(issue).textSelection(.enabled) }
                ForEach(messages.indices, id: \.self) { i in
                    VStack(alignment: .leading, spacing: 6) {
                        Text(messages[i].role == "user" ? "收到的任务" : "助手回复").bold()
                        MarkdownText(source: messages[i].content)
                    }.padding(.vertical, 6)
                }
            } else if let issue { Text(issue).textSelection(.enabled) }
            else { ProgressView().controlSize(.small) }
        }.task(id: expanded) {
            if expanded && messages == nil { await load(before: nil) }
        }
    }

    private func load(before: Int?) async {
        guard !paging else { return }
        paging = true
        defer { paging = false }
        do {
            let query = before.map { "&before=\($0)" } ?? ""
            let snapshot: History = try await api.read("conversations/\(id)/messages?limit=30" + query)
            try Task.checkCancellation()
            messages = snapshot.messages + (messages ?? [])
            earlier = snapshot.earlier
            issue = nil
        } catch { if !Task.isCancelled { issue = error.localizedDescription } }
    }
}

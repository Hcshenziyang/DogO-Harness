import SwiftUI

/// 会话执行记录和协作卡共用操作。主动停止后，用户直接在会话里发送下一条消息。
struct RunRecoveryActions: View {
    let status: String
    let resume: () -> Void

    var body: some View {
        if status == "paused" {
            Button("恢复执行", action: resume)
        } else if status == "failed" || status == "interrupted" {
            Button("重试", action: resume)
        }
    }
}

func runStepTitle(_ kind: String, _ name: String) -> String {
    let titles = ["check_output":"交付检查", "skill_workflow":"技能流程", "workflow_stage":"协作任务", "merge_group":"合并副本", "publish_files":"写回工作目录",
                      "plan_tasks":"自动拆分", "review_changes":"审查裁决", "select_changes":"人工选择改动",
                      "summary_blocked":"汇总时拦截额外操作", "revise_and_review":"返工并复审",
                      "read_file":"读取文件", "edit_file":"编辑文件", "edit_range":"替换段落", "write_file":"写入文件", "load_skill":"载入技能",
                      "search_files":"搜索文件", "run_command":"运行命令", "delegate_task":"委派任务", "memory_update":"更新记忆",
                      "read_memory":"读取记忆文档", "write_memory":"保存记忆文档"]
    return kind == "model" ? "模型请求" : titles[name] ?? name
}

private func elapsed(_ ms: Int) -> String {
    if ms < 1000 { return "\(ms) ms" }
    if ms < 60000 { return String(format: "%.1f s", Double(ms) / 1000) }
    return String(format: "%d:%02d", ms / 60000, (ms / 1000) % 60)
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
    @EnvironmentObject private var store: Workspace
    @LocalState private var skillSource: String?
    @LocalState private var runs: [SavedRun] = []
    @LocalState private var issue: String?
    @LocalState private var loading = true

    @Environment(\.dismiss) private var dismiss
    @LocalState private var selectedRun: Int?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(focusedRun == nil ? "会话执行记录" : "执行追踪").font(.title2.bold())
                if runs.contains(where: { $0.id == selectedRun && $0.live }) {
                    Label("实时更新", systemImage: "waveform.path.ecg").foregroundStyle(Color.clay).font(.caption)
                } else if focusedRun == nil && !runs.isEmpty { Text("\(runs.count) 次").foregroundStyle(.secondary) }
                Spacer()
                Button("完成") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            if loading {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let issue {
                Text(issue).foregroundStyle(Color.clay).textSelection(.enabled)
                Spacer()
            } else if runs.isEmpty {
                ContentUnavailableView("本会话还没有执行记录", systemImage: "clock")
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 8) {
                        ForEach(runs.reversed()) { run in
                            runRow(run)
                                .background(.white, in: RoundedRectangle(cornerRadius: 12))
                        }
                    }
                }
            }
        }
        .padding(22).frame(minWidth: 700, idealWidth: 850, minHeight: 460, idealHeight: 650)
        .background(Color.paper)
        .font(.callout)
        .sheet(isPresented: Binding(get: { skillSource != nil }, set: { if !$0 { skillSource = nil } })) {
            SkillManager(source: skillSource)
        }
        .task(id: conversationID) {
            do {
                let history = try await records(focusedRun)
                try Task.checkCancellation()
                runs = history.runs
                selectedRun = runs.last?.id
            } catch {
                if !Task.isCancelled { issue = error.localizedDescription }
            }
            loading = false
        }
        .task(id: selectedRun) {
            guard let id = selectedRun else { return }
            do {
                while let index = runs.firstIndex(where: { $0.id == id && $0.live }) {
                    try await Task.sleep(for: .seconds(1))
                    let updated = try await records(id)
                    try Task.checkCancellation()
                    guard selectedRun == id, let run = updated.runs.first else { return }
                    runs[index] = run
                }
            } catch {
                if !Task.isCancelled { issue = error.localizedDescription }
            }
        }
    }

    private func records(_ id: Int?) async throws -> RunHistory {
        let query = id.map { "?run_id=\($0)" } ?? ""
        return try await api.read("conversations/\(conversationID)/runs" + query)
    }

    private func arrow(_ open: Bool) -> some View {
        Image(systemName: "chevron.right").font(.caption.bold()).foregroundStyle(.secondary)
            .rotationEffect(.degrees(open ? 90 : 0))
    }

    private func badge(_ status: String) -> some View {
        let ok = ["succeeded", "completed"].contains(status)
        let problem = ["failed", "unknown", "interrupted"].contains(status)
        let active = ["running", "started", "awaiting_approval"].contains(status)
        let tint = ok ? Color(red: 0.10, green: 0.45, blue: 0.32) : problem ? Color.red : active ? Color.clay : Color.secondary
        return Text(runStatusLabel(status)).font(.caption.weight(.medium)).foregroundStyle(tint)
            .padding(.horizontal, 7).padding(.vertical, 3).background(tint.opacity(0.10), in: Capsule()).fixedSize()
    }

    private func runRow(_ run: SavedRun) -> some View {
        let open = selectedRun == run.id
        let span = run.span
        let usage = run.steps.compactMap(\.usage)
        let total = usage.reduce(0) { $0 + $1.tokens }
        return VStack(alignment: .leading, spacing: 10) {
            Button { selectedRun = open ? nil : run.id } label: {
                HStack(spacing: 10) {
                    arrow(open)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(run.message).fontWeight(.medium).lineLimit(open ? 3 : 1).help(run.message)
                        HStack(spacing: 8) {
                            Text("#\(run.id)  ·  \(run.steps.count) 步")
                            if span > 0 { Text(elapsed(span)) }
                            if !usage.isEmpty {
                                Text((usage.contains(where: \.estimated) ? "约 " : "") + "\(total) tokens")
                            }
                        }.font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                    }
                    Spacer()
                    badge(run.status)
                }.contentShape(Rectangle())
            }.buttonStyle(.plain)
            if open {
                if run.steps.contains(where: { $0.name == "workflow_stage" }) {
                    TaskGraphView(api: api, chat: conversationID, run: run.id, live: run.status == "running")
                }
                if run.live, let latest = run.steps.last(where: { ["started", "awaiting_approval"].contains($0.status) }) {
                    Label("\(runStepTitle(latest.kind, latest.name)) · \(runStatusLabel(latest.status))", systemImage: "scope")
                        .foregroundStyle(Color.clay)
                }
                HStack(spacing: 14) {
                    Label("模型", systemImage: "circle.fill").foregroundStyle(Color.indigo)
                    Label("工具与协作", systemImage: "circle.fill").foregroundStyle(Color.teal)
                    Label("等待", systemImage: "circle.fill").foregroundStyle(Color.orange)
                    Spacer()
                    Text("从首步开始 · 含等待时间").foregroundStyle(.secondary)
                }.font(.caption)
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(run.steps.indices, id: \.self) { index in
                        if index != 0 { Divider().padding(.leading, 32) }
                        stepRow(run.steps[index], number: index + 1, span: span)
                    }
                }.padding(.horizontal, 10).background(Color.rail.opacity(0.62), in: RoundedRectangle(cornerRadius: 9))
                actions(run)
            }
        }.padding(12)
    }

    private func stepRow(_ step: SavedStep, number: Int, span: Int) -> some View {
        let agent = step.worker_name ?? store.agents.first { $0.id == step.agent_id }?.name ?? "助手"
        let title = runStepTitle(step.kind, step.name)
        return DisclosureGroup {
            VStack(alignment: .leading, spacing: 6) {
                Text(verbatim: step.name).font(.caption.monospaced()).foregroundStyle(.secondary)
                if let offset = step.offset_ms {
                    let wait = step.wait_ms ?? (step.status == "awaiting_approval" ? step.span_ms ?? 0 : 0)
                    Text("开始 +\(elapsed(offset)) · 等待 \(elapsed(wait)) · 执行 \(elapsed(step.duration_ms ?? max(0, (step.span_ms ?? 0) - wait)))")
                        .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                }
                if let id = step.call_id { Text(verbatim: id).font(.caption.monospaced()).foregroundStyle(.secondary) }
                if let usage = step.usage {
                    let bill = usage.usd.map { String(format: " · 预计 $%.6f", $0) } ?? ""
                    let retry = usage.retries == 0 ? "" : " · 重试 \(usage.retries) 次"
                    Text("\(usage.model) · \(usage.estimated ? "约 " : "")\(usage.tokens) tokens\(bill)\(retry)")
                        .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                }
                if let detail = describe(step) { Text(verbatim: detail).foregroundStyle(.secondary) }
                if let result = step.result, !result.isEmpty {
                    if ["write_file", "edit_file", "edit_range"].contains(step.name),
                       let preview = try? JSONDecoder().decode(ChangePreview.self, from: Data(result.utf8)) {
                        ChangePreviewView(change: preview)
                    } else {
                        ScrollView { Text(verbatim: result).font(.caption.monospaced()).frame(maxWidth: .infinity, alignment: .leading) }
                            .frame(maxHeight: 180).padding(8).background(.white, in: RoundedRectangle(cornerRadius: 6))
                    }
                }
                if ["workflow_stage", "delegate_task"].contains(step.name),
                   let child = children.first(where: { $0.parent_call_id == step.call_id }) {
                    ChildResult(api: api, id: child.id)
                }
            }.textSelection(.enabled).padding(.vertical, 6).frame(maxWidth: .infinity, alignment: .leading)
        } label: {
            HStack(spacing: 8) {
                Text("\(number)").font(.caption.monospacedDigit()).foregroundStyle(.secondary).frame(width: 24)
                Text(title).fontWeight(.medium).lineLimit(1).frame(width: 116, alignment: .leading).help(title)
                Text(agent).foregroundStyle(.secondary).lineLimit(1).frame(width: 88, alignment: .leading).help(agent)
                timeline(step, span: span)
                Text((step.span_ms ?? step.duration_ms).map(elapsed) ?? "—")
                    .font(.caption.monospacedDigit()).foregroundStyle(.secondary).frame(width: 64, alignment: .trailing)
                badge(step.status).frame(width: 108, alignment: .trailing)
            }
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
            let failed = ["failed","interrupted","unknown"].contains(step.status)
            ZStack(alignment: .leading) {
                Capsule().fill(Color.secondary.opacity(0.10))
                if step.offset_ms != nil && step.span_ms != nil {
                    Capsule().fill(failed ? Color.red : step.kind == "model" ? Color.indigo : Color.teal)
                        .frame(width: length).offset(x: offset)
                    Capsule().fill(Color.orange).frame(width: wait).offset(x: offset)
                }
            }
        }.frame(height: 7).accessibilityHidden(true)
    }

    @ViewBuilder private func actions(_ run: SavedRun) -> some View {
        if let error = run.error, run.status != "paused" { Text(error).foregroundStyle(Color.clay).textSelection(.enabled) }
        if run.steps.contains(where: { $0.status == "unknown" }) {
            Text("有操作结果未知。请核对文件和执行记录，系统不会自动重放。")
        } else {
            RunRecoveryActions(status: run.status) {
                Task { await store.control(run.id, action: "resume"); dismiss() }
            }
        }
        if run.status == "succeeded" && store.selectedSpace != nil {
            Button("提取为技能草稿", systemImage: "book.closed") {
                skillSource = "conversations/\(conversationID)/runs/\(run.id)/skill"
            }
        }
        if run.has_changes == true {
            ChangeSelection(api: api, path: "conversations/\(conversationID)/runs/\(run.id)/changes")
        }
        if run.has_proposals == true {
            ProposalList(api: api, path: "conversations/\(conversationID)/runs/\(run.id)/proposals")
        }
    }

    private func describe(_ step: SavedStep) -> String? {
        guard let text = step.detail,
              let data = try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any] else { return step.detail }
        if step.kind == "model" {
            let effort = data["quick"] as? Bool == true ? "快速" : "思考 " + effortName(data["effort"] as? String ?? "")
            let size = (data["input_bytes"] as? Int ?? 0) / 1024
            let omitted = data["omitted"] as? Int ?? 0
            return "\(effort) · 约 \(size) KiB" + (omitted > 0 ? " · 本次省略 \(omitted) 条历史记录" : "")
        }
        if step.name == "workflow_stage" {
            let mode = data["read_only"] as? Bool == true ? "只读" : "按授权执行"
            let count = data["parallel_count"] as? Int ?? 1
            let group = data["group"] as? Int ?? 1
            let parallel = count > 1 ? " · \(count) 项并行" : ""
            return "第 \(group) 组 · 任务 \(data["stage"] as? Int ?? 0)\(parallel) · \(mode) · \(data["task"] as? String ?? "")"
        }
        var policyLine = ""
        if let policy = data["policy"] as? [String: Any], let rule = policy["rule"] as? String {
            let confirmation = data["approval"] as? String == "manual" ? "已批准一次" : step.status == "awaiting_approval" ? "等待批准" : "未执行"
            let action = ["allow":"按原权限执行", "deny":"已拒绝", "ask":confirmation][policy["action"] as? String ?? ""] ?? ""
            policyLine = "工具策略 · " + rule + " · " + action + "\n"
        }
        if let path = data["path"] as? String {
            return policyLine + [data["root"] as? String, path].compactMap { $0 }.joined(separator: "/")
        }
        if let command = data["command"] as? String {
            let mode = ["automatic": "自动放行", "manual": "手动批准"][data["approval"] as? String ?? ""] ?? "未批准"
            let scope = ExecutionSettings.scopeLabel(data["scope"] as? String ?? "")
            let wait = step.wait_ms.map { " · 等待 \($0) ms" } ?? ""
            return policyLine + "\(mode) \(scope)\(wait) · \(data["cwd"] as? String ?? "")\n\(command)"
        }
        if !policyLine.isEmpty { return policyLine + (data["name"] as? String ?? "") }
        return text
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

private struct Proposal: Decodable, Identifiable {
    let worker_name: String?
    let id: Int, path: String, agent_id: Int, stage: Int
    let base: String?, proposed: String?
}
private struct Proposals: Decodable { let proposals: [Proposal] }

private struct ProposalList: View {
    let api: API
    let path: String
    @EnvironmentObject private var store: Workspace
    @LocalState private var choices: [Proposal] = []
    @LocalState private var selected: Int?
    @LocalState private var detail: Proposal?
    @LocalState private var issue: String?
    @LocalState private var expanded = false
    var body: some View {
        DisclosureGroup("查看未合并的候选版本", isExpanded: $expanded) {
            if let issue { Text(issue).foregroundStyle(Color.clay) }
            if !choices.isEmpty {
                Picker("任务与文件", selection: $selected) {
                    ForEach(choices) { item in
                        let name = item.worker_name ?? store.agents.first { $0.id == item.agent_id }?.name ?? "助手"
                        Text("\(item.stage) · \(name) · \(item.path)").tag(Optional(item.id))
                    }
                }
                if let detail {
                    if let base = detail.base { version("本组开始前", base) }
                    version("候选版本", detail.proposed ?? "（删除文件）")
                }
            }
        }.task(id: expanded) {
            guard expanded && choices.isEmpty else { return }
            do {
                let list: Proposals = try await api.read(path)
                choices = list.proposals
                selected = choices.first?.id
            } catch { issue = error.localizedDescription }
        }.task(id: selected) {
            detail = nil
            guard let selected else { return }
            do {
                let list: Proposals = try await api.read(path + "?id=\(selected)")
                if !Task.isCancelled { detail = list.proposals.first }
            } catch { if !Task.isCancelled { issue = error.localizedDescription } }
        }
    }

    private func version(_ label: String, _ content: String) -> some View {
        VStack(alignment: .leading) {
            HStack {
                Text(label).bold()
                CopyButton(text: content)
                if content.utf8.count > 20000 { Text("仅预览开头，复制可取全文").foregroundStyle(.secondary) }
            }
            ScrollView([.horizontal, .vertical]) {
                Text(verbatim: String(decoding: content.utf8.prefix(20000), as: UTF8.self))
                    .font(.system(size: 12, design: .monospaced)).textSelection(.enabled)
            }.frame(maxHeight: 150)
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct ChangePreview: Decodable {
    let summary: String, first_line: Int, before: String, after: String, truncated: Bool, created: Bool
}

private struct ChangePreviewView: View {
    let change: ChangePreview
    var body: some View {
        DisclosureGroup((change.created ? "新建文件" : "变更区域 · 第 \(change.first_line) 行起") + " · " + change.summary) {
            VStack(alignment: .leading, spacing: 2) {
                if change.before.isEmpty && change.after.isEmpty { Text("无文本差异") }
                block(change.before, sign: "−", color: .red)
                block(change.after, sign: "+", color: .green)
                if change.truncated { Text("预览已截断，请打开工作目录核对完整变更。").foregroundStyle(.secondary) }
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
    @LocalState private var issue: String?
    var body: some View {
        DisclosureGroup("查看交接内容", isExpanded: $expanded) {
            if let messages {
                ForEach(messages.indices, id: \.self) { i in
                    VStack(alignment: .leading, spacing: 6) {
                        Text(messages[i].role == "user" ? "收到的任务" : "助手回复").bold()
                        MarkdownText(source: messages[i].content)
                    }.padding(.vertical, 6)
                }
            } else if let issue { Text(issue).textSelection(.enabled) }
            else { ProgressView().controlSize(.small) }
        }.task(id: expanded) {
            guard expanded && messages == nil else { return }
            do {
                let snapshot: History = try await api.read("conversations/\(id)/messages")
                messages = snapshot.messages
            } catch { if !Task.isCancelled { issue = error.localizedDescription } }
        }
    }
}

import SwiftUI

struct RunHistoryView: View {
    let api: API
    let conversationID: Int
    let children: [Chat]
    @EnvironmentObject private var store: Workspace
    @LocalState private var skillSource: String?
    @LocalState private var runs: [SavedRun] = []
    @LocalState private var issue: String?
    @LocalState private var loading = true

    var body: some View {
        DisclosureGroup("任务执行记录") {
            if loading { ProgressView() }
            else if let issue { Text(issue) }
            else if runs.isEmpty { Text("暂无执行记录") }
            ForEach(runs.reversed()) { run in
                DisclosureGroup {
                    if run.steps.contains(where: { $0.name == "workflow_stage" }) {
                        TaskGraphView(api: api, chat: conversationID, run: run.id, live: false)
                    }
                    ForEach(run.steps.indices, id: \.self) { index in
                        let step = run.steps[index]
                        HStack {
                            Text(store.agents.first { $0.id == step.agent_id }?.name ?? "助手")
                                .fontWeight(.medium)
                            Text(["workflow_stage":"协作任务", "merge_group":"合并副本", "publish_files":"写回项目", "plan_tasks":"自动拆分", "review_changes":"审查裁决", "select_changes":"人工选择改动"][step.name] ?? step.name).textSelection(.enabled)
                            Spacer()
                            if let ms = step.duration_ms {
                                Text("\(ms) ms").monospacedDigit().foregroundStyle(.secondary)
                            }
                            Text(label(step.status))
                        }
                        if let usage = step.usage {
                            let tokens = usage.estimated ? "约 \(usage.tokens)" : "\(usage.tokens)"
                            let bill = usage.usd.map { String(format: " · 预计 $%.6f", $0) } ?? ""
                            let retry = usage.retries == 0 ? "" : " · 重试 \(usage.retries) 次 · \(usage.model)"
                            Text("\(tokens) tokens\(bill)\(retry)").font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                        }
                        if let detail = describe(step) {
                            Text(verbatim: detail).foregroundStyle(.secondary).textSelection(.enabled)
                        }
                        if let result = step.result {
                            if ["write_file", "edit_file"].contains(step.name),
                               let preview = try? JSONDecoder().decode(ChangePreview.self, from: Data(result.utf8)) {
                                ChangePreviewView(change: preview)
                            } else { Text(verbatim: result).textSelection(.enabled) }
                        }
                        if ["workflow_stage", "delegate_task"].contains(step.name),
                           let child = children.first(where: { $0.parent_call_id == step.call_id }) {
                            ChildResult(api: api, id: child.id)
                        }
                        Divider().padding(.vertical, 4)
                    }
                    if let error = run.error { Text(error).foregroundStyle(Color.clay).textSelection(.enabled) }
                    if ["failed", "cancelled", "paused", "interrupted"].contains(run.status) {
                        if run.steps.contains(where: { $0.status == "unknown" }) {
                            Text("有操作结果未知。请核对文件和执行记录，系统不会自动重放。")
                        } else {
                            HStack {
                                Button("从断点继续") { Task { await store.control(run.id, action: "resume") } }
                                Menu("追加步数并继续") {
                                    ForEach([5, 10, 30, 60], id: \.self) { n in
                                        Button("+\(n) 步") { Task { await store.control(run.id, action: "resume", steps: n) } }
                                    }
                                }.fixedSize()
                            }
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
                } label: {
                    HStack {
                        Text(run.message).lineLimit(1)
                        Spacer()
                        Text(label(run.status))
                    }
                }
            }
        }
        .font(.callout)
        .sheet(isPresented: Binding(get: { skillSource != nil }, set: { if !$0 { skillSource = nil } })) {
            SkillManager(source: skillSource)
        }
        .task(id: conversationID) {
            do {
                let history: RunHistory = try await api.read("conversations/\(conversationID)/runs")
                try Task.checkCancellation()
                runs = history.runs
            } catch {
                if !Task.isCancelled { issue = error.localizedDescription }
            }
            loading = false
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
        if let path = data["path"] as? String { return [data["root"] as? String, path].compactMap { $0 }.joined(separator: "/") }
        if let command = data["command"] as? String {
            let mode = ["automatic": "自动放行", "manual": "手动批准"][data["approval"] as? String ?? ""] ?? "未批准"
            let scope = ["task":"本任务","project":"项目","session":"会话","once":"单次","allowlist":"允许列表"][data["scope"] as? String ?? ""] ?? (data["scope"] as? String ?? "")
            let wait = step.wait_ms.map { " · 等待 \($0) ms" } ?? ""
            return "\(mode) \(scope)\(wait) · \(data["cwd"] as? String ?? "")\n\(command)"
        }
        return text
    }

    private func label(_ status: String) -> String {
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
        default: return status
        }
    }
}

private struct Proposal: Decodable, Identifiable {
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
                        let name = store.agents.first { $0.id == item.agent_id }?.name ?? "助手"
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

private struct ChildResult: View {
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

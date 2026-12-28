import SwiftUI

extension History {
    var answerAnchors: [String: Message] {
        var result = [String: Message]()
        var question: Message?
        for item in messages {
            if item.role == "user", item.steering == nil, item.result == nil {
                question = item.question_position == nil ? nil : item
            } else if item.role == "assistant", !item.content.isEmpty {
                result[item.id] = question
            }
        }
        return result
    }
}

extension Workspace {
    func branchFamily(_ chat: Chat, archived filter: Bool? = nil) async throws -> [Chat] {
        guard let group = chat.branch_group else { return [] }
        let scope = chat.project_id.map { "project_id=\($0)" } ?? "ordinary=true"
        var byID: [Int: Chat] = [:]
        let key = group.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? ""
        for archived in filter.map({ [$0] }) ?? [false, true] {
            var cursor: String?
            repeat {
                let list = try await api.conversations("\(scope)&branch_group=\(key)&archived=\(archived)", after: cursor)
                for item in list.conversations where item.branch_group == group && item.project_id == chat.project_id {
                    byID[item.id] = item
                }
                cursor = list.next
            } while cursor != nil
        }
        return byID.values.sorted { $0.id < $1.id }
    }

    #if DOGO_BRANCHES
    func showFork(_ next: Chat, quote: String = "") throws {
        guard let source = active, source.id == next.branch_parent_id else {
            throw Problem(error: "已切换会话，请从对话树打开新分支")
        }
        var updated = source
        updated.branch_group = next.branch_group
        active = updated
        try openSide(next, quote: quote)
        watch(source.id)
    }
    #endif

    func fork(_ chat: Chat, at question: Message, title: String, prune: Bool) async throws -> Chat {
        guard let position = question.question_position, !sending, active?.id == chat.id else {
            throw Problem(error: "请重新选择提问")
        }
        var body: [String: Any] = ["position": position, "original": question.content,
            "agent_id": chat.default_agent_id, "branch": true, "after": true, "prune": prune, "title": title]
        if let project = chat.project_id { body["project_id"] = project }
        return try await api.read("conversations/\(chat.id)/fork", "POST", body)
    }

    func returnToParent(_ source: Chat, conclusion: String = "") async throws {
        let all = try await branchFamily(source)
        guard let fresh = all.first(where: { $0.id == source.id }), fresh.branch_parent_id == source.branch_parent_id,
              let parent = all.first(where: { $0.id == fresh.branch_parent_id }), active?.id == source.id, !sending else {
            throw Problem(error: "分支关系已变化，请重新打开对话树")
        }
        let text = conclusion.trimmingCharacters(in: .whitespacesAndNewlines)
        if !text.isEmpty && parent.archived == true { throw Problem(error: "请先在对话树恢复上级分支") }
        #if DOGO_BRANCHES
        guard side?.sending != true else { throw Problem(error: "请等右栏提交完成") }
        #endif
        select(parent)
        if text.isEmpty {
            pendingForkPosition = fresh.branch_position
        } else {
            draft += (draft.isEmpty ? "" : "\n\n") + "【分支结论 · \(fresh.displayTitle)】\n" + text
            saveSoon()
        }
    }
}

struct BranchButton: View {
    let question: Message
    let chat: Chat
    @LocalState private var open = false

    var body: some View {
        Button { open = true } label: { Image(systemName: "arrow.triangle.branch") }
            .help("保留本轮回答，展开支线或剪枝")
            .accessibilityLabel("从本轮回答分支")
            .sheet(isPresented: $open) { ForkSheet(chat: chat, question: question) }
    }
}

private struct ForkSheet: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    let chat: Chat
    let question: Message
    @LocalState private var title = ""
    @LocalState private var prune = false
    @LocalState private var takeaway = false
    @LocalState private var parallel = false
    @LocalState private var busy = false
    @LocalState private var error: String?
    @LocalState private var archived: Chat?
    @LocalState private var continuation: Chat?

    private var canPrune: Bool {
        guard let anchor = question.question_position, anchor >= (chat.branch_start ?? 0), chat.archived != true else { return false }
        return store.history?.messages.contains { ($0.question_position ?? -1) > anchor } == true
    }

    var body: some View {
        Group {
            if let archived {
                ConclusionSheet(chat: archived, onSkip: {
                    dismiss()
                    if let continuation, store.active?.id == chat.id { store.select(continuation) }
                })
            } else {
                VStack(alignment: .leading, spacing: 14) {
                    Text("从本轮回答继续").font(.title2.bold())
                    Text(verbatim: question.content).lineLimit(3).foregroundStyle(Color.inkSecondary)
                    Picker("方式", selection: $prune) {
                        Text("另开支线").tag(false)
                        Text("剪枝后继续").tag(true).disabled(!canPrune)
                    }.labelsHidden().pickerStyle(.segmented)
                    TextField(prune ? "归档分支名称（可选）" : "新分支名称（可选）", text: $title)
                    Text(prune ? "保留至本轮回答。原会话和后续讨论将归档，可在对话树中恢复。" : "复制截至本轮回答的公开对话。后续讨论互不影响，原会话保留。")
                        .fixedSize(horizontal: false, vertical: true)
                    #if DOGO_BRANCHES
                    if !prune { Toggle("与原对话并排讨论", isOn: $parallel) }
                    #endif
                    if prune { Toggle("剪枝后提炼被移出部分的结论，供我审核", isOn: $takeaway) }
                    Label("只改变对话上下文，不撤销文件修改或已执行的命令。", systemImage: "exclamationmark.triangle")
                        .font(.callout).foregroundStyle(Color.statusWarning)
                    if let error { Text(error).foregroundStyle(Color.statusDanger) }
                    HStack {
                        Spacer()
                        Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                        Button(prune ? "归档后续并继续" : "进入支线") { Task { await submit() } }
                            .keyboardShortcut(.defaultAction)
                            .disabled(title.count > 120 || !store.online || store.sending || (prune && !canPrune))
                    }
                }
                .padding(24).frame(width: 480).disabled(busy).interactiveDismissDisabled(busy)
            }
        }
    }

    private func submit() async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let name = title.trimmingCharacters(in: .whitespacesAndNewlines)
            let label = name.isEmpty && !prune ? "支线 · " + String(question.content.prefix(32)) : name
            let next = try await store.fork(chat, at: question, title: label, prune: prune)
            guard store.active?.id == chat.id else { await store.refreshList(); dismiss(); return }
            #if DOGO_BRANCHES
            if !prune && parallel {
                try store.showFork(next)
                dismiss()
                return
            }
            #endif
            if prune && takeaway {
                var old = chat
                old.branch_group = next.branch_group
                old.branch_parent_id = next.id
                continuation = next
                archived = old
            } else {
                dismiss()
                store.select(next)
            }
        } catch { self.error = error.localizedDescription }
    }
}

struct ConclusionSheet: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    let chat: Chat
    var onSkip: (() -> Void)?
    private var generate: Bool { onSkip != nil }
    @LocalState private var submitting = false
    @LocalState private var analysis = 0
    @LocalState private var text = ""
    @LocalState private var busy = false
    @LocalState private var error: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(generate ? "已剪枝 · 审核结论" : "带回结论").font(.title2.bold())
            Text("可手写，或由本分支默认助手的模型提炼分叉后的公开文本。只追加到上级草稿，不自动发送。")
                .foregroundStyle(Color.inkSecondary).fixedSize(horizontal: false, vertical: true)
            TextEditor(text: $text).font(.body).padding(6).frame(height: 156)
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline)).disabled(busy)
            if let error { Text(error).foregroundStyle(Color.statusDanger) }
            HStack {
                Button("提炼结论") { analysis += 1 }.disabled(busy || !text.isEmpty)
                if busy { ProgressView().controlSize(.small) }
                Spacer()
                Button(generate ? "不带回，继续主线" : "取消") {
                    if let onSkip { onSkip() } else { dismiss() }
                }.disabled(submitting).keyboardShortcut(.cancelAction)
                Button("追加到上级草稿") { Task { await finish(text) } }
                    .keyboardShortcut(.defaultAction)
                    .disabled(busy || text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(24).frame(width: 510).interactiveDismissDisabled(generate)
        .task(id: analysis) { if generate || analysis > 0 { await summarize() } }
    }

    private func summarize() async {
        struct Summary: Decodable { let text: String }
        guard !busy else { return }
        error = nil
        busy = true
        defer { busy = false }
        do {
            let result: Summary = try await store.api.read("conversations/\(chat.id)/branch-summary", "POST")
            if !Task.isCancelled { text = result.text }
        } catch { if !Task.isCancelled { self.error = error.localizedDescription } }
    }

    private func finish(_ value: String) async {
        guard !busy else { return }
        submitting = true
        busy = true
        defer { busy = false; submitting = false }
        do {
            try await store.returnToParent(chat, conclusion: value)
            dismiss()
        } catch { self.error = error.localizedDescription }
    }
}

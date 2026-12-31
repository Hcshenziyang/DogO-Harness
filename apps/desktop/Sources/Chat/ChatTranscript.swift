import SwiftUI

private struct TranscriptHeights: Equatable {
    let content, viewport: CGFloat
}

struct ChatTranscriptView: View {
    @EnvironmentObject var store: Workspace
    @Environment(\.accessibilityReduceMotion) private var reduced
    @LocalState private var scroll = TranscriptScroll()
    var onEditPrompt: (Message) -> Void
    var onOpenTrace: (Int) -> Void
    private var canReplay: Bool {
        #if DOGO_BRANCHES
        store.primary == nil && store.side?.sending != true
        #else
        true
        #endif
    }
    @LocalState private var replay: ReplayQuestion?
    @LocalState private var scrollProgress = RailProgress()
    #if DOGO_BRANCHES
    @LocalState private var showShared = false
    #endif

    private func prepare(_ message: Message, in chat: Chat, editing: Bool) {
        replay = ReplayQuestion(chat: chat, message: message, editing: editing)
    }

    private func messageRows(_ items: ArraySlice<Message>, history: History, anchors: [String: Message],
                             links: [String: [Chat]], proxy: ScrollViewProxy) -> some View {
        // LazyVStack 只能通过 ForEach 的标识定位尚未创建的行。
        // 调度生成的执行调整已在讨论下方展示，不能把它再画成用户的一条发言。
        ForEach(items.filter(history.shows), id: \.transcriptID) { message in
            VStack(alignment: .leading, spacing: 18) {
                if message.id == store.gapRow {
                    Button {
                        Task { await scroll.loadGap(proxy) }
                    } label: {
                        Label(store.loadingEarlier ? "正在加载…" : "加载中间的对话（每页 30 轮）",
                              systemImage: "arrow.up.and.down")
                    }
                    .buttonStyle(SoftPillStyle())
                    .disabled(store.loadingEarlier)
                    .frame(maxWidth: .infinity)
                }
                if let paused = message.paused_turn {
                    PausedTurnRow(paused: paused, chat: history.conversation,
                                  source: message.continued_from, onOpenTrace: onOpenTrace)
                } else if let result = message.result {
                    CommandResultCard(command: message.content, result: result)
                } else if message.role == "user" {
                    UserMessageRow(
                        text: message.content,
                        images: message.images,
                        steering: message.steering,
                        canEdit: !store.sending && store.draftEmpty,
                        question: message,
                        replay: canReplay && message.question_position != nil
                            && history.progress.turns.isEmpty && !store.sending ? { editing in
                                prepare(message, in: history.conversation, editing: editing)
                            } : nil
                    ) {
                        onEditPrompt(message)
                    }
                    ContinuationLink(source: message.continued_from, onOpenTrace: onOpenTrace)
                    DiscussionRows(items: message.discussions)
                    if let run = message.trace_id, message.timeline?.isEmpty == false || message.review != nil {
                        ExecutionProcessView(
                            review: message.review,
                            steps: message.timeline,
                            failed: message.status == "failed",
                            canRetry: message.retryable == true && store.canResumeRun(run),
                            run: run,
                            task: history.latest_task.flatMap { $0.run == run ? $0 : nil },
                            trace: { onOpenTrace(run) }
                        ).id(run)
                    }
                } else {
                    AssistantMessageRow(
                        text: message.content,
                        stopped: message.status == "cancelled",
                        question: anchors[message.id]
                    )
                    #if DOGO_BRANCHES
                    if let children = links[message.id], store.primary == nil {
                        BranchLinks(chats: children)
                    }
                    #endif
                }
            }
            .readingAnchor(message.transcriptID, scroll: scroll)
        }
    }

    // 仅历史消息按需创建。流式回复和审批卡会反复改变高度，若与底部锚点同在
    // LazyVStack 内，滚到底部时可能只剩锚点，整条运行中的消息都被回收。
    @ViewBuilder
    private func historyRows(_ history: History, proxy: ScrollViewProxy) -> some View {
        if !history.messages.isEmpty || history.earlier != nil || history.conversation.branch_parent_id != nil {
            LazyVStack(alignment: .leading, spacing: 18) {
                #if DOGO_BRANCHES
                let shared = history.sharedPrefix
                let canPage = shared.isEmpty || showShared
                #else
                let canPage = true
                #endif
                if history.earlier != nil && canPage {
                    Button {
                        #if DOGO_BRANCHES
                        showShared = true
                        #endif
                        Task { await scroll.loadEarlier(proxy) }
                    } label: {
                        Label(store.loadingEarlier ? "正在加载…" : "加载更早的 30 轮对话", systemImage: "clock.arrow.circlepath")
                    }
                    .buttonStyle(SoftPillStyle())
                    .disabled(store.loadingEarlier)
                    .frame(maxWidth: .infinity, alignment: .center)
                }

                #if DOGO_BRANCHES
                let anchors = history.answerAnchors
                let links = history.branchLinks(in: store.branchChats, anchors: anchors)
                if !shared.isEmpty || (history.conversation.branch_parent_id != nil && history.earlier == nil) {
                    if showShared {
                        messageRows(shared, history: history, anchors: anchors, links: links, proxy: proxy)
                    }
                    BranchOrigin(chat: history.conversation, count: shared.filter { $0.question_position != nil }.count,
                                 hasMore: history.earlier != nil, expanded: showShared) {
                        showShared.toggle()
                        if showShared, let last = shared.last(where: { $0.question_position != nil }) {
                            scroll.jump(last.transcriptID, proxy: proxy)
                        } else if let first = history.messages.dropFirst(shared.count).first {
                            scroll.jump(first.transcriptID, proxy: proxy)
                        } else {
                            scroll.latest(proxy)
                        }
                    }
                    if history.messages.count == shared.count, history.progress.turns.isEmpty,
                       history.standalonePause == nil, history.conversation.archived != true {
                        Text("从这里继续讨论").font(.headline).foregroundStyle(Color.inkSecondary)
                            .frame(maxWidth: .infinity).padding(.top, 28)
                    }
                }
                messageRows(history.messages.dropFirst(shared.count), history: history, anchors: anchors, links: links, proxy: proxy)
                #else
                messageRows(history.messages[...], history: history, anchors: [:], links: [:], proxy: proxy)
                #endif
            }
        }
    }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    if store.loading && store.history == nil {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text("正在加载会话…").font(.callout).foregroundStyle(Color.inkSecondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.vertical, 8)
                    }
                    if let history = store.history {
                        historyRows(history, proxy: proxy)
                        if history.progress.turns.isEmpty,
                           let task = history.latest_task, task.status == "succeeded",
                           task.execution != nil || task.acceptanceOutcome != nil {
                            Button { onOpenTrace(task.run) } label: {
                                HStack(spacing: 6) {
                                    Text(task.title + " · 任务完成")
                                    if let execution = task.execution { StatusPill(text: execution.label, tint: execution.tint) }
                                    if let acceptance = task.acceptanceOutcome { StatusPill(text: acceptance.label, tint: acceptance.tint) }
                                    if let delivery = task.delivery { StatusPill(text: delivery.label, tint: delivery.tint) }
                                }
                            }
                            .buttonStyle(SoftPillStyle())
                            .help("查看执行、验收和交付记录")
                        }
                        if let notices = history.notifications, !notices.isEmpty {
                            DisclosureGroup("会话通知（\(notices.count)） · \(notices.first?.text.prefix(36) ?? "")") {
                                ForEach(notices) { item in
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text("\(item.source) · \(item.status == "visible" ? "仅展示" : item.status == "consumed" ? "已处理" : "待读取")")
                                            .font(.caption).foregroundStyle(.secondary)
                                        Text(verbatim: item.text).textSelection(.enabled)
                                    }.frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 4)
                                }
                            }.lineLimit(nil)
                        }
                        if let paused = history.standalonePause {
                            PausedTurnRow(paused: paused, chat: history.conversation,
                                          source: nil, onOpenTrace: onOpenTrace)
                                .readingAnchor(.turn(paused.id), scroll: scroll)
                                .id(TranscriptQuestion.ID.turn(paused.id))
                        }

                        ForEach(history.progress.turns, id: \.transcriptID) { turn in
                            VStack(alignment: .leading, spacing: 18) {
                                UserMessageRow(text: turn.message, images: turn.images, steering: nil, canEdit: false) {}
                                ContinuationLink(source: turn.task?.continued_from, onOpenTrace: onOpenTrace)
                                ForEach(turn.userGuidance, id: \.offset) { _, item in
                                    UserMessageRow(text: item.message, images: item.images, steering: item.pending ? "pending" : "applied", canEdit: false) {}
                                }
                                DiscussionRows(items: turn.discussions)
                                if let run = turn.status == "queued" ? nil : turn.id,
                                   turn.review != nil || turn.timeline?.isEmpty == false {
                                    ExecutionProcessView(
                                        review: turn.review,
                                        steps: turn.timeline,
                                        failed: false,
                                        canRetry: false,
                                        run: run,
                                        trace: { onOpenTrace(run) }
                                    )
                                }
                                if turn.status == "running" {
                                    LiveProgressView(turn: turn, onOpenTrace: { onOpenTrace(turn.id) })
                                    if let task = turn.task { TaskPhaseStatuses(task: task) }
                                }
                                if let command = turn.command {
                                    ApprovalCard(command: command, turn: turn)
                                } else if let partial = turn.partial {
                                    AssistantMessageRow(
                                        text: partial,
                                        generating: true
                                    )
                                } else if turn.status != "running" {
                                    HStack(spacing: 10) {
                                        ProgressView().controlSize(.small)
                                        Text(turn.status == "queued" ? "排队中" : "正在停止")
                                            .font(.callout)
                                            .foregroundStyle(Color.inkSecondary)
                                        if turn.status == "queued" {
                                            Button("撤回") { Task { await store.stop(turn) } }
                                                .buttonStyle(SoftPillStyle())
                                        }
                                    }
                                }
                            }
                            .readingAnchor(turn.transcriptID, scroll: scroll)
                            .id(turn.transcriptID)
                        }
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .frame(maxWidth: 760)
                .padding(.horizontal, 28)
                .padding(.vertical, 18)
                .frame(maxWidth: .infinity)
                .onGeometryChange(for: TranscriptHeights.self) { geometry in
                    // 只看正文和可视区域的高度，手动移动滚动条不触发追随。
                    TranscriptHeights(content: geometry.size.height, viewport: geometry.bounds(of: .scrollView)?.height ?? 0)
                } action: { _ in scroll.layoutChanged(proxy) }
                .onGeometryChange(for: Int?.self) { geometry in
                    guard let viewport = geometry.bounds(of: .scrollView) else { return nil }
                    let range = geometry.size.height - viewport.height
                    guard range > 1 else { return nil }
                    return Int((min(max(viewport.minY / range, 0), 1) * 100).rounded())
                } action: { scrollProgress.percent = $0 }
                .background {
                    if #unavailable(macOS 15) { LegacyScrollObserver(scroll: scroll) }
                }
            }
            .modifier(TrackBottom(scroll: scroll))
            .overlay(alignment: .leading) {
                if let history = store.history {
                    QuestionRail(questions: history.questions, progress: scrollProgress) { target in
                        #if DOGO_BRANCHES
                        if history.sharedPrefix.contains(where: { $0.transcriptID == target }) { showShared = true }
                        #endif
                        scroll.jump(target, proxy: proxy)
                    }
                }
            }
            .task(id: store.history?.conversation.id) {
                guard let history = store.history else { return }
                let chat = history.conversation.id
                #if DOGO_BRANCHES
                if let saved = store.readingPositions[chat],
                   history.sharedPrefix.contains(where: { $0.transcriptID == saved }) {
                    showShared = true
                }
                #endif
                scroll.open(chat, history: history, store: store, proxy: proxy)
                #if DOGO_BRANCHES
                if let position = store.pendingForkPosition {
                    store.pendingForkPosition = nil
                    if position < (history.conversation.branch_start ?? 0) { showShared = true }
                    await scroll.jumpToFork(position, proxy: proxy)
                }
                #endif
            }
            .onDisappear { scroll.close() }
            .overlay(alignment: .bottom) {
                Group {
                    if !scroll.following {
                        Button {
                            withAnimation(Motion.panel.animation(reduced: reduced)) {
                                scroll.latest(proxy)
                            }
                        } label: {
                            HStack(spacing: 5) {
                                Image(systemName: "arrow.down")
                                Text("最新消息")
                            }
                            .font(.caption.weight(.medium))
                            .foregroundStyle(Color.ink)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 6)
                            .background(Color.surface.opacity(0.96), in: Capsule())
                            .overlay(Capsule().stroke(Color.hairline, lineWidth: 1))
                            .shadow(color: .black.opacity(0.08), radius: 8, y: 3)
                        }
                        .buttonStyle(PressFeedback())
                        .help("回到最新消息")
                        .padding(.bottom, 12)
                        .transition(.opacity)
                    }
                }
                .motion(.state, value: scroll.following)
            }
        }
        // 淡入只改变透明度，避免自动滚底读到动画过渡中的内容高度。
        .animation(Motion.page.animation(reduced: reduced)) { content in
            content.opacity(store.history == nil && !store.loading ? 0 : 1)
        }
        .sheet(item: $replay) { item in ReplaySheet(item: item) }
    }
}

/// 续办是另一次运行，两个方向各自打开对应的执行记录。
private struct ContinuationLink: View {
    let source: Int?
    let onOpenTrace: (Int) -> Void

    var body: some View {
        if let source {
            Button("续办自运行 #\(source)", systemImage: "arrow.turn.up.left") { onOpenTrace(source) }
                .buttonStyle(.link).font(.callout)
                .help("查看原暂停任务的执行追踪")
        }
    }
}

/// 暂停记录和当前任务可以同时存在。旧接口的单条暂停也使用相同的恢复检查。
private struct PausedTurnRow: View {
    let paused: PausedTurn
    let chat: Chat
    let source: Int?
    let onOpenTrace: (Int) -> Void
    @EnvironmentObject private var store: Workspace

    private var successor: Int? { paused.successor ?? store.history?.successor(of: paused.id) }
    private var label: String {
        if successor != nil { return "已续办" }
        if paused.unknown { return "已暂停 · 请核对未知结果" }
        return paused.loop_pause == true ? "连续多批无进展，已暂停" : "已暂停"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            UserMessageRow(text: paused.message, images: paused.images, steering: nil, canEdit: false) {}
            ContinuationLink(source: source ?? paused.task?.continued_from, onOpenTrace: onOpenTrace)
            DiscussionRows(items: paused.discussions)
            SurfaceCard(padding: 12, background: Color.surfaceMuted) {
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        StatusPill(text: label, tint: successor == nil ? .statusWarning : .statusInfo,
                                   icon: successor == nil ? "pause.circle.fill" : "arrow.turn.down.right")
                        Spacer()
                        Button("执行追踪") { onOpenTrace(paused.id) }.buttonStyle(SoftPillStyle())
                    }
                    if let reason = paused.task?.pause_reason, !reason.isEmpty {
                        Text(verbatim: successor == nil ? reason : "原暂停原因 · " + reason)
                            .font(.callout).textSelection(.enabled)
                    }
                    if let successor {
                        Button("查看续办记录 #\(successor)") { onOpenTrace(successor) }
                            .buttonStyle(.link)
                    } else {
                        if let task = paused.task { TaskPhaseStatuses(task: task) }
                        if !paused.unknown, chat.archived != true {
                            recovery
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private var recovery: some View {
        if store.history?.progress.turns.isEmpty == false {
            Text("本会话仍有任务在运行或排队，空闲后可检查恢复条件。")
                .font(.caption).foregroundStyle(Color.inkSecondary)
        } else if !paused.resumable {
            Text("此断点已无法直接恢复。可发送新消息，说明要继续的工作。")
                .font(.callout).foregroundStyle(Color.inkSecondary)
        } else {
            if let task = paused.task {
                let bound = store.resumeMode(task)
                let effective = task.actualMode(ceiling: bound)
                Text("恢复时上限 " + bound.title + " · 实际 " + effective.title +
                     (task.automatic ? " · 自动任务只能收紧权限" : ""))
                    .font(.caption).foregroundStyle(Color.inkSecondary)
            }
            RunRecoveryActions(status: "paused", task: paused.task) { permission in
                Task { await store.control(paused.id, action: "resume", permission: permission, conversation: chat.id) }
            }
            .disabled(!store.canResumeRun(paused.id))
        }
    }
}

private struct UserMessageRow: View {
    @EnvironmentObject var store: Workspace
    let text: String
    var images: [String]? = nil
    let steering: String?
    let canEdit: Bool
    var question: Message? = nil
    var replay: ((Bool) -> Void)? = nil
    let onEdit: () -> Void
    @LocalState private var hover = false

    var body: some View {
        VStack(alignment: .trailing, spacing: 5) {
            if let steering {
                StatusPill(
                    text: steering == "pending" ? "引导本轮 · 等待生效" :
                          steering == "unapplied" ? "引导本轮 · 未生效" :
                          steering == "submitted" ? "本轮补充" : "已加入本轮",
                    tint: .statusInfo,
                    icon: "arrow.turn.up.right"
                )
            }
            if let images, let chat = store.active?.id {
                HistoryImages(chat: chat, ids: images)
            }
            Text(text)
                .font(.system(size: 15))
                .lineSpacing(4.5)
                .textSelection(.enabled)
                .padding(.vertical, 11)
                .padding(.horizontal, 16)
                .background(Color.rail, in: RoundedRectangle(cornerRadius: 17))
                .overlay(RoundedRectangle(cornerRadius: 17).stroke(Color.hairline.opacity(0.65), lineWidth: 1))

            HStack(spacing: 8) {
                CopyButton(text: text)
                if let replay {
                    #if DOGO_BRANCHES
                    if let question, let history = store.history, store.primary == nil {
                        BranchButton(question: question, chat: history.conversation)
                    }
                    #endif
                    Button { replay(true) } label: { Image(systemName: "pencil") }
                        .help("编辑提问并生成新分支")
                    Menu {
                        Button("重新生成") { replay(false) }
                        Button("复制到输入框", action: onEdit).disabled(!canEdit)
                    } label: {
                        Image(systemName: "ellipsis")
                            .frame(width: 22, height: 22)
                            .contentShape(Rectangle())
                    }
                    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                } else if canEdit {
                    Button(action: onEdit) { Image(systemName: "square.and.pencil") }
                        .help("复制到输入框")
                }
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(Color.inkSecondary)
            .padding(.trailing, 6)
            .opacity(hover ? 1 : 0)
            .allowsHitTesting(hover)
            .accessibilityHidden(!hover)
            .motion(.hover, value: hover)
        }
        .padding(.leading, 52)
        .frame(maxWidth: .infinity, alignment: .trailing)
        .onHover { hover = $0 }
    }
}

/// 讨论与原任务共用一轮。只有调度 Agent 选择介入时才有发给执行 Agent 的指令。
private struct DiscussionRows: View {
    let items: [RunDiscussion]?

    var body: some View {
        ForEach(items ?? []) { item in
            UserMessageRow(text: item.message, steering: nil, canEdit: false) {}
            AssistantMessageRow(text: item.answer ?? "", discussion: item)
        }
    }
}

/// 讨论提交后即可看到独立分工，等回复时不必展开主任务的执行追踪。
private struct DiscussionAssignmentRow: View {
    let agent: RunDiscussion.Assignment
    @LocalState private var expanded = false

    @ViewBuilder private var result: some View {
        if let summary = agent.public_summary, !summary.isEmpty {
            HStack(alignment: .firstTextBaseline) {
                Text("结果摘要").fontWeight(.medium).fixedSize()
                Text(verbatim: summary).foregroundStyle(Color.ink)
            }
        }
        if let blocker = agent.public_blocker, !blocker.isEmpty {
            HStack(alignment: .firstTextBaseline) {
                Text("受阻原因").fontWeight(.medium).fixedSize().foregroundStyle(Color.statusWarning)
                Text(verbatim: blocker).foregroundStyle(Color.ink)
            }
        }
    }

    var body: some View {
        DisclosureGroup(isExpanded: $expanded) {
            VStack(alignment: .leading, spacing: 6) {
                result
                Text("分工内容").fontWeight(.medium)
                Text(verbatim: agent.message).foregroundStyle(Color.ink)
                if !agent.reason.isEmpty {
                    Text("分派原因").fontWeight(.medium)
                    Text(verbatim: agent.reason)
                }
                if agent.status != "running", let progress = agent.progress, !progress.isEmpty {
                    Text("分派时的说明").fontWeight(.medium)
                    Text(verbatim: progress)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, 4)
            .textSelection(.enabled)
        } label: {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 8) {
                    Text("执行 Agent #\(agent.id)").fontWeight(.medium)
                    StatusPill(text: agent.outcome.label, tint: agent.status == "running" ? .statusInfo : agent.outcome.tint)
                }
                if let workspace = agent.workspaceLabel {
                    Text(verbatim: workspace)
                        .font(.caption)
                        .foregroundStyle(agent.freshness == "changed" ? Color.statusWarning : Color.inkSecondary)
                }
                if !expanded { result.lineLimit(2) }
            }
        }
        .font(.callout)
        .foregroundStyle(Color.inkSecondary)
        if agent.status == "running", let progress = agent.progress, !progress.isEmpty {
            Text(verbatim: progress).font(.callout).foregroundStyle(Color.inkSecondary)
        }
    }
}

private struct AssistantMessageRow: View {
    let text: String
    var generating = false
    var stopped = false
    var question: Message? = nil
    var discussion: RunDiscussion? = nil
    @EnvironmentObject private var store: Workspace
    @LocalState private var hover = false

    var body: some View {
        MarkdownContent(source: text, streaming: generating) { reply in
            message(reply)
        }
    }

    private func message(_ reply: MarkdownBody) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                ZStack {
                    Circle().fill(Color.claySoft)
                    Circle().stroke(Color.clayBorder, lineWidth: 1)
                    Mark(size: 13)
                }
                .frame(width: 24, height: 24)
                Text(discussion == nil ? "DogO" : "调度 Agent")
                    .font(.system(size: 13.5, weight: .semibold))
                    .foregroundStyle(Color.ink)
                if let discussion {
                    StatusPill(text: discussion.decisionLabel,
                               tint: discussion.status == "failed" ? .statusWarning :
                                 discussion.ordinal == nil && !discussion.hasAssignments ? .inkSecondary : .statusInfo)
                }
                if generating {
                    StatusPill(text: "生成中", tint: .clay)
                }
                Spacer(minLength: 8)
                if !reply.blocks.isEmpty && !generating {
                    let visibleText = reply.plainText
                    HStack(spacing: 4) {
                        #if DOGO_BRANCHES
                        if let question, store.primary == nil, store.active?.archived != true,
                           store.history?.progress.turns.isEmpty == true {
                            QuoteBranch(source: visibleText, question: question).disabled(store.sending || store.side?.sending == true)
                        }
                        #endif
                        CopyButton(text: visibleText)
                    }
                    .font(.caption)
                    .opacity(hover ? 1 : 0)
                    .motion(.hover, value: hover)
                    .allowsHitTesting(hover)
                    .accessibilityHidden(!hover)
                }
            }

            if !text.isEmpty {
                reply.padding(.leading, 28)
            }

            if let assignments = discussion?.agents, !assignments.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(assignments) { agent in
                        DiscussionAssignmentRow(agent: agent)
                    }
                }
                .padding(.leading, 28)
            }

            if let revisit = discussion?.revisitLabel {
                Label(revisit, systemImage: "clock.arrow.circlepath")
                    .font(.caption)
                    .foregroundStyle(Color.inkSecondary)
                    .padding(.leading, 28)
                    .help("这是调度 Agent 答复时的约定，实际复查情况请查看执行追踪。")
            }

            if let discussion, discussion.reason?.isEmpty == false || discussion.instruction?.isEmpty == false {
                DisclosureGroup(discussion.ordinal == nil ? "判断依据" : "判断依据与执行调整") {
                    VStack(alignment: .leading, spacing: 6) {
                        if let reason = discussion.reason, !reason.isEmpty {
                            Text(verbatim: reason)
                        }
                        if let instruction = discussion.instruction, !instruction.isEmpty {
                            Text("发给执行 Agent 的指令").fontWeight(.medium)
                            Text(verbatim: instruction).foregroundStyle(Color.ink)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, 4)
                    .textSelection(.enabled)
                }
                .font(.callout)
                .foregroundStyle(Color.inkSecondary)
                .padding(.leading, 28)
            }

            if stopped {
                HStack(spacing: 6) {
                    Image(systemName: "stop.circle")
                    Text(text.isEmpty ? "已停止，尚未生成回复" : "已停止 · 回复未完成")
                }
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)
                .padding(.leading, 28)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onHover { hover = $0 }
    }
}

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
    var onOpenDelegates: () -> Void = {}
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
        let executor = store.agents.first { $0.id == message.agent_id }?.id ?? chat.default_agent_id
        replay = ReplayQuestion(chat: chat, message: message, executor: executor, editing: editing)
    }

    private func messageRows(_ items: ArraySlice<Message>, history: History, anchors: [String: Message],
                             links: [String: [Chat]]) -> some View {
        // LazyVStack 只能通过 ForEach 的标识定位尚未创建的行。
        ForEach(items, id: \.transcriptID) { message in
            VStack(alignment: .leading, spacing: 18) {
                if let result = message.result {
                    CommandResultCard(command: message.content, result: result)
                } else if message.role == "user" {
                    UserMessageRow(
                        text: message.content,
                        images: message.images,
                        steering: message.steering,
                        canEdit: !store.sending && store.draftEmpty,
                        question: message,
                        replay: canReplay && message.question_position != nil && history.conversation.parent_call_id == nil
                            && history.progress.turns.isEmpty && !store.sending ? { editing in
                                prepare(message, in: history.conversation, editing: editing)
                            } : nil
                    ) {
                        onEditPrompt(message)
                    }
                    if let results = message.assistance, let run = message.trace_id {
                        AssistanceDisclosure(results: results, question: message.content, run: run, onExpand: scroll.pause)
                    }
                    if let run = message.trace_id, message.timeline?.isEmpty == false || message.review != nil {
                        ExecutionProcessView(
                            review: message.review,
                            steps: message.timeline,
                            failed: message.status == "failed",
                            canRetry: message.retryable == true && history.progress.turns.isEmpty,
                            run: run,
                            trace: { onOpenTrace(run) },
                            onOpenDelegates: onOpenDelegates
                        ).id(run)
                    }
                    if let summary = message.collaboration {
                        CollaborationCard(chat: history.conversation.id, summary: summary)
                            .id("collaboration-\(summary.id)")
                    }
                } else {
                    AssistantMessageRow(
                        text: message.content,
                        agentName: store.agentName(message.agent_id) ?? "DogO",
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

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 18) {
                    if store.loading && store.history == nil {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text("正在加载会话…").font(.callout).foregroundStyle(Color.inkSecondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.vertical, 8)
                    }
                    if let history = store.history {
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
                                messageRows(shared, history: history, anchors: anchors, links: links)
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
                               history.paused == nil, history.recovery == nil, history.conversation.archived != true {
                                Text("从这里继续讨论").font(.headline).foregroundStyle(Color.inkSecondary)
                                    .frame(maxWidth: .infinity).padding(.top, 28)
                            }
                        }
                        messageRows(history.messages.dropFirst(shared.count), history: history, anchors: anchors, links: links)
                        #else
                        messageRows(history.messages[...], history: history, anchors: [:], links: [:])
                        #endif
                        if let notices = history.notifications, !notices.isEmpty {
                            DisclosureGroup("会话通知（\(notices.count)） · \(notices.first?.text.prefix(36) ?? "")") {
                                ForEach(notices) { item in
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text("\(item.source) · \(item.status == "visible" ? "仅展示" : item.status == "consumed" ? "助手已处理" : "待助手读取")")
                                            .font(.caption).foregroundStyle(.secondary)
                                        Text(verbatim: item.text).textSelection(.enabled)
                                    }.frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 4)
                                }
                            }.lineLimit(nil)
                        }
                        if history.progress.turns.isEmpty {
                            if let paused = history.paused {
                                UserMessageRow(text: paused.message, images: paused.images, steering: nil, canEdit: false) {}
                                    .readingAnchor(.turn(paused.id), scroll: scroll)
                                    .id(TranscriptQuestion.ID.turn(paused.id))
                                SurfaceCard(padding: 12, background: Color.surfaceMuted) {
                                    HStack(spacing: 12) {
                                        StatusPill(
                                            text: paused.unknown ? "已暂停 · 请核对未知结果" : (paused.loop_pause == true ? "重复读取，已自动暂停" : "已暂停"),
                                            tint: .statusWarning,
                                            icon: "pause.circle.fill"
                                        )
                                        Button("执行追踪") { onOpenTrace(paused.id) }
                                            .buttonStyle(SoftPillStyle())
                                        Spacer()
                                        if !paused.unknown {
                                            Button("恢复执行") {
                                                Task { await store.control(paused.id, action: "resume") }
                                            }
                                            .buttonStyle(.borderedProminent)
                                            .controlSize(.small)
                                        }
                                    }
                                }
                            }
                            if let recovery = history.recovery {
                                if let text = recovery.message {
                                    UserMessageRow(text: text, steering: nil, canEdit: false) {}
                                        .readingAnchor(.recovery(recovery.id), scroll: scroll)
                                        .id(TranscriptQuestion.ID.recovery(recovery.id))
                                }
                                CollaborationCard(chat: history.conversation.id, summary: recovery)
                                    .id("collaboration-\(recovery.id)")
                            }
                        }

                        ForEach(history.progress.turns, id: \.transcriptID) { turn in
                            VStack(alignment: .leading, spacing: 18) {
                                UserMessageRow(text: turn.message, images: turn.images, steering: nil, canEdit: false) {}
                                ForEach(Array((turn.steering ?? []).enumerated()), id: \.offset) { _, item in
                                    UserMessageRow(text: item.message, images: item.images, steering: item.pending ? "pending" : "applied", canEdit: false) {}
                                }
                                if let results = turn.assistance {
                                    AssistanceDisclosure(results: results, question: turn.message, run: turn.id, active: true, onExpand: scroll.pause)
                                }
                                if let run = turn.status == "queued" ? nil : turn.id,
                                   turn.review != nil || turn.timeline?.isEmpty == false {
                                    ExecutionProcessView(
                                        review: turn.review,
                                        steps: turn.timeline,
                                        failed: false,
                                        canRetry: false,
                                        run: run,
                                        trace: { onOpenTrace(run) },
                                        onOpenDelegates: onOpenDelegates
                                    )
                                }
                                if let summary = turn.collaboration {
                                    CollaborationCard(chat: history.conversation.id, summary: summary)
                                        .id("collaboration-\(summary.id)")
                                }
                                if turn.status == "running" {
                                    LiveProgressView(turn: turn, onOpenTrace: { onOpenTrace(turn.id) })
                                }
                                if let command = turn.command {
                                    ApprovalCard(command: command, turn: turn)
                                } else if let partial = turn.partial {
                                    AssistantMessageRow(
                                        text: partial,
                                        agentName: store.agentName(turn.agent_id) ?? "DogO",
                                        generating: true
                                    )
                                } else if turn.collaboration == nil && turn.status != "running" {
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
                } action: { _ in scroll.requestBottom(proxy) }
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
        .opacity(store.history == nil && !store.loading ? 0 : 1)
        .motion(.page, value: store.history != nil)
        .sheet(item: $replay) { item in ReplaySheet(item: item) }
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

private struct AssistantMessageRow: View {
    let text: String
    let agentName: String
    var generating = false
    var stopped = false
    var question: Message? = nil
    @EnvironmentObject private var store: Workspace
    @LocalState private var hover = false

    private var canReview: Bool {
        !generating && !stopped && store.active?.parent_call_id == nil && store.active?.archived != true
            && !store.sending && store.draftEmpty && store.history?.progress.turns.isEmpty == true
    }

    private var reviewAction: ((String) -> Void)? {
        guard canReview else { return nil }
        return { [weak store] text in store?.reviewAnswer(text) }
    }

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
                Text(agentName)
                    .font(.system(size: 13.5, weight: .semibold))
                    .foregroundStyle(Color.ink)
                if generating {
                    StatusPill(text: "生成中", tint: .clay)
                }
                Spacer(minLength: 8)
                if !reply.blocks.isEmpty && !generating {
                    let visibleText = reply.plainText
                    HStack(spacing: 4) {
                        #if DOGO_BRANCHES
                        if let question, store.primary == nil, store.active?.archived != true,
                           store.active?.parent_call_id == nil, store.history?.progress.turns.isEmpty == true {
                            QuoteBranch(source: visibleText, question: question).disabled(store.sending || store.side?.sending == true)
                        }
                        #endif
                        if canReview {
                            Button { store.reviewAnswer(visibleText) } label: {
                                Image(systemName: "person.badge.plus")
                            }
                            .buttonStyle(.plain)
                            .help("请其他助手复核")
                            .accessibilityLabel("请其他助手复核")
                        }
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
                reply.reviewable(reviewAction).padding(.leading, 28)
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

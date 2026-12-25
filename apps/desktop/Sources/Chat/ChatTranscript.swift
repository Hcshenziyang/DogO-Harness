import SwiftUI

struct ChatTranscriptView: View {
    @EnvironmentObject var store: Workspace
    @Binding var followReply: Bool
    var onEditPrompt: (Message) -> Void
    var onOpenTrace: (Int) -> Void
    var onOpenDelegates: () -> Void = {}
    @LocalState private var replay: ReplayQuestion?

    private func prepare(_ message: Message, in chat: Chat, editing: Bool) {
        let executor = store.agents.first { $0.id == message.agent_id }?.id ?? chat.default_agent_id
        replay = ReplayQuestion(chat: chat, message: message, executor: executor, editing: editing)
    }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 18) {
                    if store.loading {
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.small)
                            Text("正在加载会话…").font(.callout).foregroundStyle(Color.inkSecondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.vertical, 8)
                    }
                    if let history = store.history {
                        if history.earlier != nil {
                            Button {
                                followReply = false
                                Task { await store.loadEarlier() }
                            } label: {
                                Label(store.loadingEarlier ? "正在加载…" : "加载更早的 30 轮对话", systemImage: "clock.arrow.circlepath")
                            }
                            .buttonStyle(SoftPillStyle())
                            .disabled(store.loadingEarlier)
                            .frame(maxWidth: .infinity, alignment: .center)
                        }

                        ForEach(history.messages, id: \.id) { message in
                            if let result = message.result {
                                CommandResultCard(command: message.content, result: result)
                            } else if message.role == "user" {
                                UserMessageRow(
                                    text: message.content,
                                    images: message.images,
                                    steering: message.steering,
                                    canEdit: !store.sending && store.draftEmpty,
                                    replay: message.question_position != nil && history.conversation.parent_call_id == nil
                                        && history.progress.turns.isEmpty && !store.sending ? { editing in
                                            prepare(message, in: history.conversation, editing: editing)
                                        } : nil
                                ) {
                                    onEditPrompt(message)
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
                                    stopped: message.status == "cancelled"
                                )
                            }
                        }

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
                                }
                                CollaborationCard(chat: history.conversation.id, summary: recovery)
                                    .id("collaboration-\(recovery.id)")
                            }
                        }

                        ForEach(history.progress.turns) { turn in
                            UserMessageRow(text: turn.message, images: turn.images, steering: nil, canEdit: false) {}
                            ForEach(Array((turn.steering ?? []).enumerated()), id: \.offset) { _, item in
                                UserMessageRow(text: item.message, images: item.images, steering: item.pending ? "pending" : "applied", canEdit: false) {}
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
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }
                .frame(maxWidth: 760)
                .padding(.horizontal, 28)
                .padding(.vertical, 18)
                .frame(maxWidth: .infinity)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { _ in
                    if followReply { proxy.scrollTo("bottom", anchor: .bottom) }
                }
            }
            .modifier(TrackBottom(follow: $followReply))
            .onAppear { followReply = true }
            .onChange(of: store.history?.messages.count) { old, _ in
                if old == nil || followReply { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .onChange(of: store.history?.progress.turns.first?.timeline?.last?.id) { _, _ in
                if followReply { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .onChange(of: store.history?.progress.turns.count) { _, _ in
                if followReply { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .overlay(alignment: .bottom) {
                if !followReply {
                    Button {
                        followReply = true
                        withAnimation(.easeOut(duration: 0.2)) {
                            proxy.scrollTo("bottom", anchor: .bottom)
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
                    .buttonStyle(.plain)
                    .help("回到最新消息")
                    .padding(.bottom, 12)
                }
            }
        }
        .id(store.active?.id)
        .sheet(item: $replay) { item in ReplaySheet(item: item) }
    }
}

private struct UserMessageRow: View {
    @EnvironmentObject var store: Workspace
    let text: String
    var images: [String]? = nil
    let steering: String?
    let canEdit: Bool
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
            .animation(.easeOut(duration: 0.14), value: hover)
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
    @LocalState private var hover = false
    @LocalState private var raw = false

    var body: some View {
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
                if !text.isEmpty && !generating {
                    HStack(spacing: 4) {
                        CopyButton(text: text)
                        Button {
                            raw.toggle()
                        } label: {
                            Text(raw ? "排版" : "原文")
                                .padding(.horizontal, 5)
                                .padding(.vertical, 3)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .foregroundStyle(raw ? Color.ink : Color.inkSecondary)
                        .help(raw ? "查看排版后的回复" : "查看原始 Markdown")
                        .accessibilityLabel(raw ? "查看排版后的回复" : "查看原始 Markdown")
                    }
                    .font(.caption)
                    .opacity(hover || raw ? 1 : 0)
                    .allowsHitTesting(hover || raw)
                    .accessibilityHidden(!hover && !raw)
                }
            }

            if !text.isEmpty {
                if raw {
                    Text(verbatim: text)
                        .font(.system(size: 13, design: .monospaced))
                        .textSelection(.enabled)
                        .padding(12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
                        .padding(.leading, 28)
                } else {
                    MarkdownText(source: text, streaming: generating, showFooter: false)
                        .padding(.leading, 28)
                }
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

private struct TrackBottom: ViewModifier {
    @Binding var follow: Bool

    func body(content: Content) -> some View {
        if #available(macOS 15, *) {
            content.onScrollPhaseChange { _, phase, context in
                switch phase {
                case .interacting, .tracking, .decelerating:
                    follow = false
                case .idle:
                    let geometry = context.geometry
                    follow = geometry.contentSize.height - geometry.visibleRect.maxY < 64
                default: break
                }
            }
        } else {
            content
        }
    }
}

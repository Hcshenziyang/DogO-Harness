import SwiftUI
import AppKit

/// 每个会话视图独立跟随；仅按钮可见性变化需要重新计算视图。
@MainActor @Observable final class TranscriptScroll {
    private(set) var following = true
    private let frame = DisplayUpdate()
    @ObservationIgnored private var top: TranscriptQuestion.ID?
    @ObservationIgnored private var landing: TranscriptQuestion.ID?
    @ObservationIgnored private var interacting = false
    @ObservationIgnored private var navigation = 0
    @ObservationIgnored private weak var store: Workspace?
    @ObservationIgnored private var chat: Int?

    func open(_ id: Int, history: History, store: Workspace, proxy: ScrollViewProxy) {
        self.store = store
        chat = id
        if let target = store.readingPositions[id],
           history.messages.contains(where: { $0.transcriptID == target }) || history.questions.contains(where: { $0.id == target }) {
            jump(target, proxy: proxy)
        } else {
            store.readingPositions[id] = nil
            cancelMovement()
            following = true
            layoutChanged(proxy)
        }
    }

    private func cancelMovement() {
        navigation += 1
        frame.cancel()
        landing = nil
        interacting = false
    }

    func close() {
        cancelMovement()
        remember()
        chat = nil
    }

    // 切换时 Workspace 会先清空历史再触发 onDisappear，必须在离开前记录顶部行。
    private func remember() {
        guard !following, let chat, let top, let store, store.active?.id == chat,
              store.history?.conversation.id == chat else { return }
        store.readingPositions[chat] = top
    }

    func record(_ id: TranscriptQuestion.ID) {
        top = id
        remember()
    }

    func layoutChanged(_ proxy: ScrollViewProxy) {
        guard chat != nil else { return }
        if let target = landing {
            // 刚跳到未排版的历史行时，实际行高可能取代估值。只在这一帧校正一次。
            landing = nil
            frame.submit { proxy.scrollTo(target, anchor: .top) }
        } else if following {
            frame.submit { proxy.scrollTo("bottom", anchor: .bottom) }
        }
    }

    /// 主动展开长内容时保留阅读位置，正文高度变化不应把用户拉回末尾。
    func pause() {
        cancelMovement()
        following = false
        remember()
    }

    func jump(_ target: TranscriptQuestion.ID, proxy: ScrollViewProxy) {
        pause()
        record(target)
        frame.submit { [weak self] in
            guard let self else { return }
            self.landing = target
            self.frame.submit { [weak self] in self?.landing = nil }
            proxy.scrollTo(target, anchor: .top)
        }
    }

    #if DOGO_BRANCHES
    func jumpToFork(_ position: Int, proxy: ScrollViewProxy) async {
        guard let chat, let store else { return }
        pause()
        let request = navigation
        let target = await store.forkTarget(in: chat, at: position)
        guard !Task.isCancelled, navigation == request, store.active?.id == chat else { return }
        if let target { jump(target, proxy: proxy) }
        else if store.issue == nil { store.issue = "未找到原始提问，已打开上级会话" }
    }
    #endif

    // 只在用户仍停在加载入口时恢复原首条消息，不能覆盖等待期间的滚动或目录跳转。
    func loadEarlier(_ proxy: ScrollViewProxy) async {
        guard let store, let chat, store.active?.id == chat,
              let first = store.history?.messages.first?.transcriptID else { return }
        pause()
        let request = navigation
        await store.loadEarlier()
        guard navigation == request, store.active?.id == chat,
              let messages = store.history?.messages, messages.first?.transcriptID != first,
              messages.contains(where: { $0.transcriptID == first }) else { return }
        jump(first, proxy: proxy)
    }

    func loadGap(_ proxy: ScrollViewProxy) async {
        guard let store, let chat, store.active?.id == chat, let row = store.gapRow,
              let previous = store.history?.messages.prefix(while: { $0.id != row }).last?.id else { return }
        pause()
        let request = navigation
        await store.loadEarlier(inGap: true)
        guard !Task.isCancelled, navigation == request, store.active?.id == chat, store.gapRow != row,
              let messages = store.history?.messages, let index = messages.firstIndex(where: { $0.id == previous }),
              index + 1 < messages.count else { return }
        jump(messages[index + 1].transcriptID, proxy: proxy)
    }

    func latest(_ proxy: ScrollViewProxy) {
        cancelMovement()
        following = true
        if let chat { store?.readingPositions[chat] = nil }
        proxy.scrollTo("bottom", anchor: .bottom)
    }

    func beginInteraction() {
        pause()
        interacting = true
    }

    func endInteraction(distance: CGFloat) {
        // 目录跳转和主动回到底部也会产生 idle，不能把它们当成手势结束。
        guard interacting else { return }
        interacting = false
        following = distance <= 8
        if following, let chat { store?.readingPositions[chat] = nil }
    }
}

extension View {
    func readingAnchor(_ id: TranscriptQuestion.ID, scroll: TranscriptScroll) -> some View {
        onGeometryChange(for: Bool.self) { geometry in
            guard let viewport = geometry.bounds(of: .scrollView) else { return false }
            return viewport.minY >= -18 && viewport.minY < geometry.size.height
        } action: { visible in
            if visible { scroll.record(id) }
        }
    }
}

struct TrackBottom: ViewModifier {
    let scroll: TranscriptScroll

    func body(content: Content) -> some View {
        if #available(macOS 15, *) {
            content.onScrollPhaseChange { _, phase, context in
                switch phase {
                case .interacting, .tracking, .decelerating: scroll.beginInteraction()
                case .idle:
                    let geometry = context.geometry
                    scroll.endInteraction(distance: geometry.contentSize.height - geometry.visibleRect.maxY)
                default: break
                }
            }
        } else { content }
    }
}

/// macOS 14 没有 onScrollPhaseChange。只订阅所在滚动区，忽略分栏、代码块及附件滚动。
struct LegacyScrollObserver: NSViewRepresentable {
    let scroll: TranscriptScroll
    func makeNSView(context: Context) -> Probe { Probe(frame: .zero) }
    func updateNSView(_ view: Probe, context: Context) { view.scroll = scroll }
    static func dismantleNSView(_ view: Probe, coordinator: ()) { view.detach() }

    final class Probe: NSView {
        weak var scroll: TranscriptScroll?
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            detach()
            guard window != nil, let parent = enclosingScrollView else { return }
            let center = NotificationCenter.default
            center.addObserver(self, selector: #selector(start), name: NSScrollView.willStartLiveScrollNotification, object: parent)
            center.addObserver(self, selector: #selector(end), name: NSScrollView.didEndLiveScrollNotification, object: parent)
        }
        func detach() { NotificationCenter.default.removeObserver(self) }
        @objc private func start(_ note: Notification) { scroll?.beginInteraction() }
        @objc private func end(_ note: Notification) {
            guard let parent = note.object as? NSScrollView, let document = parent.documentView else { return }
            let visible = parent.documentVisibleRect
            scroll?.endInteraction(distance: document.isFlipped ? document.bounds.maxY - visible.maxY : visible.minY)
        }
    }
}

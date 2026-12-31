import SwiftUI

// 百分比只在目录内部读取，滚动时无需重建整段会话。
@Observable final class RailProgress {
    var percent: Int?
}

struct QuestionRail: View {
    @EnvironmentObject private var store: Workspace
    let questions: [TranscriptQuestion]
    let progress: RailProgress
    let jump: (TranscriptQuestion.ID) -> Void
    @LocalState private var open = false
    @LocalState private var hovering = false
    @LocalState private var focus: TranscriptQuestion.ID?

    @LocalState private var children = [Int: [Chat]]()

    var body: some View {
        let hasMore = store.active?.branch_group != nil || store.history?.earlier != nil
        if !questions.isEmpty && (hasMore || (questions.count > 1 && progress.percent != nil)) {
            let count = min(questions.count, 14)
            let current = Int((Double((progress.percent ?? 0) * (count - 1)) / 100).rounded())
            VStack(spacing: 0) {
                ForEach(0..<count, id: \.self) { index in
                    Button {
                        let offset = index * (questions.count - 1) / max(1, count - 1)
                        focus = questions[offset].id
                        open = true
                    } label: {
                        Capsule()
                            .fill(index == current ? Color.clay : Color.inkSecondary)
                            .frame(width: index == current ? 12 : 5, height: 3)
                            .frame(width: 26, height: 12)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("打开提问目录")
                }
            }
            .opacity(hovering || open ? 0.95 : 0.42)
            .onHover { hovering = $0 }
            .motion(.hover, value: hovering)
            .motion(.state, value: open)
            .help("提问目录")
            .popover(isPresented: $open, arrowEdge: .trailing) { directory }
        }
    }

    private var directory: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("提问目录").font(.headline)
                Spacer()
                if store.history?.earlier != nil {
                    Button(store.loadingEarlier ? "正在加载…" : "加载更早的提问") {
                        Task { await store.loadEarlier() }
                    }
                    .buttonStyle(SoftPillStyle())
                    .disabled(store.loadingEarlier)
                }
            }
            .padding(.horizontal, 8)
            .frame(height: 28)
            Divider()
            ScrollViewReader { reader in
                ScrollView {
                    LazyVStack(spacing: 2) {
                        ForEach(questions) { question in
                            Button {
                                open = false
                                jump(question.id)
                            } label: {
                                Text(verbatim: question.preview)
                                    .lineLimit(2)
                                    .multilineTextAlignment(.leading)
                                    .foregroundStyle(Color.ink)
                                    .padding(.vertical, 5)
                            }
                            .buttonStyle(RailButton(selected: question.id == focus, accent: true))
                            .help(question.preview)
                            #if DOGO_BRANCHES
                            if let position = question.position, let items = children[position] {
                                ForEach(items) { child in
                                    Button {
                                        do { try store.openSide(child); open = false }
                                        catch { store.report(error) }
                                    } label: {
                                        Label(child.title + (child.archived == true ? "（归档）" : ""), systemImage: "arrow.triangle.branch")
                                            .lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                                    }.buttonStyle(.plain).padding(.leading, 24).foregroundStyle(Color.clay)
                                }
                            }
                            #endif
                        }
                    }
                }
                .frame(height: min(CGFloat(questions.count) * 48 + CGFloat(children.values.flatMap { $0 }.count) * 30, 340))
                .onAppear {
                    if let focus { reader.scrollTo(focus, anchor: .center) }
                }
                .onChange(of: questions.first?.id) { _, first in
                    if let first {
                        focus = first
                        reader.scrollTo(first, anchor: .top)
                    }
                }
            }
        }
        .padding(10)
        .frame(width: 320)
        #if DOGO_BRANCHES
        .task(id: store.active?.id) {
            children = [:]
            guard let chat = store.active, store.primary == nil, chat.branch_group != nil else { return }
            do {
                let family = try await store.branchFamily(chat)
                guard !Task.isCancelled, chat.id == store.active?.id else { return }
                children = Dictionary(grouping: family.filter { $0.branch_parent_id == chat.id }) { $0.branch_position ?? -1 }
            } catch { if !Task.isCancelled { store.report(error) } }
        }
        #endif
    }
}

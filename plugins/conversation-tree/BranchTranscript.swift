import SwiftUI

extension History {
    /// branch_start 属于本会话，branch_position 属于上级。折叠只改变显示，不修改历史。
    var sharedPrefix: ArraySlice<Message> {
        guard conversation.branch_parent_id != nil, let start = conversation.branch_start else {
            return messages.prefix(0)
        }
        return messages.prefix { item in
            guard item.role == "user", item.steering == nil, item.result == nil else { return true }
            // 失败提问不占历史位置，不能把它及后续消息误收进共同历史。
            guard let position = item.question_position else { return false }
            return position < start
        }
    }

    /// 每个分叉点只在该轮最后一条回答下展示一次。
    func branchLinks(in chats: [Chat], anchors: [String: Message]) -> [String: [Chat]] {
        guard conversation.branch_group != nil else { return [:] }
        var answers = [Int: String]()
        for item in messages {
            if let position = anchors[item.id]?.question_position { answers[position] = item.id }
        }
        var links = [String: [Chat]]()
        for child in chats where child.branch_parent_id == conversation.id && child.belongsToTree(of: conversation)
                && child.archived != true {
            if let position = child.branch_position, let answer = answers[position] {
                links[answer, default: []].append(child)
            }
        }
        return links
    }
}

extension Workspace {
    /// 仅在主动回到分叉点时补取较早的页。跨会话切换或分页未推进时立即停止。
    func forkTarget(in chat: Int, at position: Int) async -> TranscriptQuestion.ID? {
        while active?.id == chat, !Task.isCancelled, let before = history?.earlier, before > position {
            await loadEarlier()
            guard let history, history.earlier.map({ $0 < before }) ?? true else { return nil }
        }
        guard active?.id == chat, !Task.isCancelled else { return nil }
        return history?.messages.first { $0.question_position == position }?.transcriptID
    }
}

struct BranchOrigin: View {
    @EnvironmentObject private var store: Workspace
    let chat: Chat
    let count: Int
    let hasMore: Bool
    let expanded: Bool
    let toggle: () -> Void
    @LocalState private var switching = false
    @LocalState private var conclusion = false

    var body: some View {
        HStack(spacing: 10) {
            if count > 0 {
                Button(action: toggle) {
                    HStack(spacing: 5) {
                        Image(systemName: expanded ? "chevron.down" : "chevron.right").font(.caption2.bold())
                        Text(expanded ? "收起共同历史" : hasMore ? "共同历史" : "共同历史 · \(count) 轮")
                    }
                }
            } else if let parent = store.branchChats.first(where: { $0.id == chat.branch_parent_id }) {
                Text(verbatim: "来自 " + parent.displayTitle)
            }
            Rectangle().fill(Color.hairline).frame(height: 1)
            if store.primary == nil {
                Button {
                    switching = true
                    Task {
                        defer { switching = false }
                        do { try await store.returnToParent(chat) } catch { store.report(error) }
                    }
                } label: {
                    Label("回到分叉点", systemImage: "arrow.turn.up.left")
                }
                .help("返回上级的原始提问，保留支线和草稿")
                Button { conclusion = true } label: {
                    Label("带回结论", systemImage: "text.badge.plus")
                }
                .help("审核后追加到上级草稿")
                .sheet(isPresented: $conclusion) { ConclusionSheet(chat: chat) }
            }
        }
        .buttonStyle(.plain).font(.callout).lineLimit(1)
        .foregroundStyle(Color.inkSecondary)
        .disabled(switching || store.sending || store.side?.sending == true)
    }
}

struct BranchLinks: View {
    @EnvironmentObject private var store: Workspace
    let chats: [Chat]

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            ForEach(chats) { chat in
                Button { store.select(chat) } label: {
                    Label { Text(verbatim: chat.displayTitle).lineLimit(1) }
                    icon: { Image(systemName: "arrow.triangle.branch") }
                }
                .buttonStyle(SoftPillStyle()).help("打开支线 · " + chat.displayTitle)
            }
        }
    }
}

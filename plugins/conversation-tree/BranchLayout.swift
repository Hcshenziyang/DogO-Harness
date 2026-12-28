import Foundation

extension Chat {
    func belongsToTree(of other: Chat) -> Bool {
        project_id == other.project_id && branch_group != nil && branch_group == other.branch_group
    }
}

/// 目录与完整树共用父子关系。缺少父节点时就地作为根展示，避免归档或移动后支线失联。
struct BranchLayout {
    struct Row: Identifiable {
        var id: Int { chat.id }
        let chat: Chat
        let depth: Int
        let onPath: Bool
        let parentRow: Int?
        // 还有后续同级节点的层级，侧栏连接线穿过这些层级。
        var guides = IndexSet()
        var descendants = 0
        var hasChildren: Bool { descendants > 0 }
        var task: LiveTask?
    }
    let rows: [Row]

    static func path(to active: Chat, in chats: [Chat]) -> [Int] {
        guard active.branch_parent_id != nil else { return [] }
        let byID = Dictionary(chats.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var path = [Int]()
        var seen = Set([active.id])
        var next = (byID[active.id] ?? active).branch_parent_id
        while let id = next, let parent = byID[id], parent.belongsToTree(of: active), seen.insert(id).inserted {
            path.append(id)
            next = parent.branch_parent_id
        }
        return path
    }

    init(_ family: [Chat], active: Int?, archived: Bool, folded: Set<Int>, running: [LiveTask] = []) {
        let byID = Dictionary(family.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var children = [Int: [Chat]]()
        var parents = [Int: Int]()
        for chat in family {
            if let parent = chat.branch_parent_id.flatMap({ byID[$0] }), chat.belongsToTree(of: parent) {
                children[parent.id, default: []].append(chat)
                parents[chat.id] = parent.id
            }
        }
        for id in children.keys {
            children[id]?.sort {
                ($0.pinned != true ? 1 : 0, $0.branch_position ?? -1, $0.id)
                    < ($1.pinned != true ? 1 : 0, $1.branch_position ?? -1, $1.id)
            }
        }
        let activity = Dictionary(running.map { ($0.chat.id, $0) }, uniquingKeysWith: Self.preferred)
        var path = Set<Int>()
        var cursor = active
        while let id = cursor, path.insert(id).inserted { cursor = parents[id] }
        // 完整树默认保留通向可见后代的归档中间层。
        var visible = Set<Int>()
        for chat in family where archived || chat.archived != true || chat.id == active {
            cursor = chat.id
            while let id = cursor, visible.insert(id).inserted { cursor = parents[id] }
        }

        var result = [Row]()
        var visited = Set<Int>()
        func visit(_ chat: Chat, depth: Int, from: Int?, hiddenBy: Int?, guides: IndexSet = []) -> Int {
            guard visible.contains(chat.id), visited.insert(chat.id).inserted else { return 0 }
            let index = result.count
            if let hiddenBy {
                // 折叠时只把运行状态传到最近的可见祖先，不替换祖先的标题和 ID。
                if let task = activity[chat.id] {
                    let current = result[hiddenBy].task
                    result[hiddenBy].task = current.map { Self.preferred($0, task) } ?? task
                }
            } else {
                result.append(Row(chat: chat, depth: depth, onPath: path.contains(chat.id),
                                  parentRow: from, guides: guides, task: activity[chat.id]))
            }
            let owner = hiddenBy ?? (folded.contains(chat.id) ? index : nil)
            var count = 0
            let items = children[chat.id]?.filter { visible.contains($0.id) } ?? []
            for child in items {
                var lines = guides
                if child.id != items.last?.id { lines.insert(depth) }
                count += visit(child, depth: depth + 1, from: index, hiddenBy: owner, guides: lines)
            }
            if hiddenBy == nil { result[index].descendants = count }
            return count + 1
        }

        // 列表已按置顶和更新时间排序。每棵树首次出现时从根展开，同级位置按分叉点固定。
        for item in family where visible.contains(item.id) && !visited.contains(item.id) {
            var root = item
            var seen = Set<Int>()
            while let id = parents[root.id], seen.insert(id).inserted, let parent = byID[id] {
                root = parent
            }
            _ = visit(root, depth: 0, from: nil, hiddenBy: nil)
        }
        rows = result
    }

    private static func preferred(_ first: LiveTask, _ next: LiveTask) -> LiveTask {
        first.pending || first.question == true ? first : next.pending || next.question == true ? next : first
    }
}

import SwiftUI

struct BranchControls: View {
    @EnvironmentObject private var store: Workspace
    let chat: Chat
    @LocalState private var tree = false
    @LocalState private var conclusion = false
    @LocalState private var switching = false

    var body: some View {
        HStack(spacing: 8) {
            Button { tree = true } label: {
                Label("对话树", systemImage: "point.3.connected.trianglepath.dotted")
            }
            .sheet(isPresented: $tree) { BranchTree(chat: chat) }
            if chat.branch_parent_id != nil {
                Button {
                    switching = true
                    Task {
                        defer { switching = false }
                        do { try await store.returnToParent(chat) } catch { store.report(error) }
                    }
                } label: { Image(systemName: "arrow.turn.up.left") }
                .help("返回上级分支，保留本分支")
                Button { conclusion = true } label: { Image(systemName: "text.badge.plus") }
                    .help("带回结论")
                    .sheet(isPresented: $conclusion) { ConclusionSheet(chat: chat) }
            }
        }
        .buttonStyle(.plain).fixedSize().disabled(store.sending || switching)
    }
}

// 归档节点默认收起为一条路径上的中间层；保留其下仍在使用的讨论。
struct BranchLayout {
    struct Row: Identifiable {
        var id: Int { chat.id }
        let chat: Chat
        let depth: Int
        let hasChildren: Bool
        let onPath: Bool
        let parentRow: Int?
    }
    let rows: [Row]

    init(_ family: [Chat], active: Int, archived: Bool, folded: Set<Int>) {
        let byID = Dictionary(family.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let children = Dictionary(grouping: family) { chat -> Int? in
            chat.branch_parent_id.flatMap { byID[$0]?.id }
        }
        var path = Set<Int>()
        var cursor: Int? = active
        while let id = cursor, path.insert(id).inserted { cursor = byID[id]?.branch_parent_id }
        var visible = Set<Int>()
        for chat in family where archived || chat.archived != true || chat.id == active {
            cursor = chat.id
            while let id = cursor, visible.insert(id).inserted { cursor = byID[id]?.branch_parent_id }
        }
        var result: [Row] = []
        func visit(_ parent: Int?, depth: Int, from: Int?) {
            for chat in children[parent] ?? [] where visible.contains(chat.id) {
                let index = result.count
                let hasChildren = children[chat.id]?.contains { visible.contains($0.id) } == true
                result.append(Row(chat: chat, depth: depth, hasChildren: hasChildren,
                                  onPath: path.contains(chat.id), parentRow: from))
                if hasChildren && !folded.contains(chat.id) {
                    visit(chat.id, depth: depth + 1, from: index)
                }
            }
        }
        visit(nil, depth: 0, from: nil)
        rows = result
    }
}

struct BranchTree: View {
    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject private var store: Workspace
    let chat: Chat
    @LocalState private var family = [Chat]()
    @LocalState private var comparing = false
    @LocalState private var folded = Set<Int>()
    @LocalState private var archived = false
    @LocalState private var busy = false
    @LocalState private var error: String?

    private let indent: CGFloat = 44
    private let pitch: CGFloat = 64

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("对话树", systemImage: "arrow.triangle.branch").font(.title2.bold())
                Spacer()
                if busy { ProgressView().controlSize(.small) }
                Button("对比与综合") { comparing = true }
                    .disabled(family.count < 2 || busy)
                    .sheet(isPresented: $comparing) {
                        BranchComparison(chat: chat, family: family, closeTree: { dismiss() })
                    }
                Button("全部展开") { folded.removeAll() }.disabled(folded.isEmpty)
                Toggle("显示归档", isOn: $archived).toggleStyle(.checkbox)
            }
            if let error { Text(error).foregroundStyle(Color.statusDanger) }
            let rows = BranchLayout(family, active: chat.id, archived: archived, folded: folded).rows
            ScrollViewReader { proxy in
                ScrollView([.vertical, .horizontal]) {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(rows) { row in
                            node(row).padding(.leading, CGFloat(row.depth) * indent).frame(height: pitch)
                        }
                    }
                    .background { edges(rows) }.padding(18)
                    .motion(.disclosure, value: folded)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(Color.rail, in: RoundedRectangle(cornerRadius: 12))
                .onChange(of: family.isEmpty) { _, empty in
                    if !empty { proxy.scrollTo(chat.id, anchor: .center) }
                }
            }
            HStack {
                Text("选择分支打开对话 · 归档不删除历史").font(.caption).foregroundStyle(Color.inkSecondary)
                Spacer()
                Button("关闭") { dismiss() }.keyboardShortcut(.cancelAction)
            }
        }
        .padding(20).frame(width: 620, height: 460).foregroundStyle(Color.ink)
        .task { await reload() }
    }

    private func edges(_ rows: [BranchLayout.Row]) -> some View {
        Canvas { context, _ in
            for (index, row) in rows.enumerated() {
                guard let parent = row.parentRow else { continue }
                let x = CGFloat(row.depth - 1) * indent + 24
                let y = (CGFloat(index) + 0.5) * pitch
                var path = Path()
                path.move(to: CGPoint(x: x, y: (CGFloat(parent) + 0.5) * pitch))
                path.addLine(to: CGPoint(x: x, y: y - 9))
                path.addQuadCurve(to: CGPoint(x: x + 9, y: y), control: CGPoint(x: x, y: y))
                path.addLine(to: CGPoint(x: x + indent - 24, y: y))
                context.stroke(path, with: .color(row.onPath ? .clay : .inkSecondary.opacity(0.45)), lineWidth: 1.5)
            }
        }
    }

    private func node(_ row: BranchLayout.Row) -> some View {
        let item = row.chat
        let current = item.id == chat.id
        return HStack(spacing: 8) {
            Button {
                if !folded.insert(item.id).inserted { folded.remove(item.id) }
            } label: {
                Image(systemName: row.hasChildren ? "chevron.right" : "circle.fill")
                    .rotationEffect(.degrees(row.hasChildren && !folded.contains(item.id) ? 90 : 0))
                    .font(.caption).foregroundStyle(row.onPath ? Color.clay : Color.inkSecondary)
                    .frame(width: 24, height: 30).contentShape(Rectangle())
            }.buttonStyle(.plain).disabled(!row.hasChildren).help("展开或折叠子分支")
            Button {
                dismiss()
                if !current { store.select(item) }
            } label: {
                HStack {
                    Text(verbatim: item.title).lineLimit(1).fontWeight(current ? .semibold : .regular)
                    Spacer()
                    if current { Text("当前").font(.caption.bold()).foregroundStyle(Color.clay) }
                    if item.archived == true { Image(systemName: "archivebox").foregroundStyle(Color.inkSecondary) }
                }.frame(height: 42).contentShape(Rectangle())
            }.buttonStyle(.plain).help(item.title)
            #if DOGO_BRANCHES
            if !current {
                Button {
                    do { try store.openSide(item); dismiss() }
                    catch { self.error = error.localizedDescription }
                } label: { Image(systemName: "rectangle.split.2x1") }
                .help("在右侧并排打开").accessibilityLabel("并排讨论")
            }
            #endif
            if item.archived == true {
                Button("恢复") { Task { await reload(restoring: item) } }.controlSize(.small).disabled(busy)
            }
        }
        .padding(.horizontal, 12).frame(width: 356, height: 48)
        .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(row.onPath ? Color.clay : Color.hairline))
    }

    private func reload(restoring item: Chat? = nil) async {
        guard !busy else { return }
        error = nil
        busy = true
        defer { busy = false }
        do {
            if let item {
                let updated: Chat = try await store.api.read("conversations/\(item.id)", "PATCH", ["archived": false])
                if store.active?.id == item.id { store.select(updated) }
                await store.refreshList()
            }
            family = try await store.branchFamily(chat)
        } catch { self.error = error.localizedDescription }
    }
}

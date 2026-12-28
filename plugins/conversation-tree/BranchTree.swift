import SwiftUI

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
    // 可以从任意一行预览，当前标识和草稿操作只能指向真正打开的对话。
    private var selected: Chat? {
        guard let active = store.active, active.belongsToTree(of: chat) else { return nil }
        return active
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("对话树", systemImage: "arrow.triangle.branch").font(.title2.bold())
                Spacer()
                if busy { ProgressView().controlSize(.small) }
                if let selected {
                    Button("对比与综合") { comparing = true }
                        .disabled(family.count < 2 || busy)
                        .sheet(isPresented: $comparing) {
                            BranchComparison(chat: selected, family: family, closeTree: { dismiss() })
                        }
                }
                Button("全部展开") { folded.removeAll() }.disabled(folded.isEmpty)
                Toggle("显示归档", isOn: $archived).toggleStyle(.checkbox)
            }
            if let error { Text(error).foregroundStyle(Color.statusDanger) }
            let rows = BranchLayout(family, active: selected?.id, archived: archived, folded: folded).rows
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
                    if !empty { proxy.scrollTo(selected?.id ?? chat.id, anchor: .center) }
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
        let current = item.id == selected?.id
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
                    Text(verbatim: item.displayTitle).lineLimit(1).fontWeight(current ? .semibold : .regular)
                    Spacer()
                    if current { Text("当前").font(.caption.bold()).foregroundStyle(Color.clay) }
                    if item.archived == true { Image(systemName: "archivebox").foregroundStyle(Color.inkSecondary) }
                }.frame(height: 42).contentShape(Rectangle())
            }.buttonStyle(.plain).help(item.displayTitle)
            if !current && selected != nil {
                Button {
                    do { try store.openSide(item); dismiss() }
                    catch { self.error = error.localizedDescription }
                } label: { Image(systemName: "rectangle.split.2x1") }
                .help("在右侧并排打开").accessibilityLabel("并排讨论")
            }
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
            if family.isEmpty && chat.archived == true { archived = true }
            if let item {
                let updated: Chat = try await store.api.read("conversations/\(item.id)", "PATCH", ["archived": false])
                if store.active?.id == item.id { store.select(updated) }
                await store.refreshList()
            }
            family = try await store.branchFamily(chat)
        } catch { self.error = error.localizedDescription }
    }
}

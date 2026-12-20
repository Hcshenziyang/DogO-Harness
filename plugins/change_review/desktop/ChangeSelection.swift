import SwiftUI

private struct FileSummary: Decodable, Identifiable {
    let id: Int, revision: Int, path: String, origin: String
    let original: Bool, applied: Bool
    var status: String {
        if original { return origin == "preview" ? "未应用" : "已撤销" }
        return applied ? "已应用" : "部分应用"
    }
}
private struct FileList: Decodable { let changes: [FileSummary] }
private struct FileDiff: Decodable, Identifiable {
    let id: Int, revision: Int, path: String
    let hunks: [Hunk], keep: Set<Int>
    let before: String?, after: String?
    struct Hunk: Decodable, Identifiable {
        let id: Int, old_line: Int, new_line: Int, before: String, after: String
    }
}

struct ChangeSelection: View {
    let api: API
    let path: String
    @LocalState private var files = [FileSummary]()
    @LocalState private var selected: Int?
    @LocalState private var diff: FileDiff?
    @LocalState private var keep = Set<Int>()
    @LocalState private var expanded = false
    @LocalState private var editing = false
    @LocalState private var confirm: String?
    @LocalState private var note: String?

    var body: some View {
        SurfaceCard(padding: 10, radius: 10, background: Color.surfaceMuted) {
            DisclosureGroup("文件变更与撤销", isExpanded: $expanded) {
                VStack(alignment: .leading, spacing: 10) {
                    if let note { Text(note).foregroundStyle(Color.clay).textSelection(.enabled) }
                    if !files.isEmpty {
                        HStack {
                            Picker("文件", selection: $selected) {
                                ForEach(files) { file in
                                    Text(file.path + " · " + file.status).tag(Optional(file.id))
                                }
                            }
                            Button("撤销本次文件变更", role: .destructive) { confirm = "撤销本次文件变更" }
                                .disabled(files.allSatisfy(\.original))
                        }
                        if let diff, diff.id == selected {
                            detail(diff)
                        }
                    }
                }.disabled(editing).padding(.top, 6)
            }
        }
        .task(id: expanded) { if expanded { await refresh() } }
        .task(id: selected) { if let selected { await load(selected) } }
        .confirmationDialog(confirm ?? "更改工作目录中的文件", isPresented: Binding(
            get: { confirm != nil }, set: { if !$0 { confirm = nil } }
        ), titleVisibility: .visible) {
            if let action = confirm {
                Button(action, role: .destructive) {
                    let all = action == "撤销本次文件变更"
                    Task { await apply(all: all) }
                }
            }
            Button("取消", role: .cancel) {}
        } message: {
            Text("仅处理记录中的文件变更。命令和外部服务的副作用无法撤销。遇到外部编辑时会中止写回。部分应用后请重新运行测试。")
        }
    }

    private func detail(_ file: FileDiff) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Button("全选") { keep = Set(file.hunks.map(\.id)) }
                Button("全不选") { keep.removeAll() }
                Spacer()
                Button("应用此文件所选变更") { confirm = "应用此文件所选变更" }
                    .buttonStyle(.borderedProminent)
                    .disabled(keep == file.keep)
            }
            Text("勾选保留的改动，取消勾选可撤销对应段。").font(.caption).foregroundStyle(Color.inkSecondary)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 10) {
                    ForEach(file.hunks) { hunk in
                        Toggle("原第 \(hunk.old_line) 行 → 新第 \(hunk.new_line) 行", isOn: Binding(
                            get: { keep.contains(hunk.id) }, set: { selected in
                                if selected { keep.insert(hunk.id) } else { keep.remove(hunk.id) }
                            }))
                        if !hunk.before.isEmpty { excerpt(hunk.before, .statusDanger) }
                        if !hunk.after.isEmpty { excerpt(hunk.after, .statusSuccess) }
                    }
                }
            }.frame(maxHeight: 280)
            DisclosureGroup("对照完整文件") {
                if let before = file.before { Text("修改前").font(.caption); excerpt(before, .gray) }
                if let after = file.after { Text("修改后").font(.caption); excerpt(after, .gray) }
            }
        }
    }

    private func excerpt(_ text: String, _ color: Color) -> some View {
        ScrollView([.horizontal, .vertical]) {
            Text(verbatim: text).font(.system(size: 12, design: .monospaced))
                .textSelection(.enabled).padding(8)
        }.frame(maxWidth: .infinity, maxHeight: 190, alignment: .leading)
            .background(color.opacity(0.09), in: RoundedRectangle(cornerRadius: 6))
            .overlay(alignment: .topTrailing) { CopyButton(text: text).padding(4) }
    }

    private func refresh() async {
        do {
            let list: FileList = try await api.read(path)
            try Task.checkCancellation()
            files = list.changes
            if !files.contains(where: { $0.id == selected }) { selected = files.first?.id }
            else if let selected { await load(selected) }
        } catch { if !Task.isCancelled { note = error.localizedDescription } }
    }

    private func load(_ id: Int) async {
        diff = nil
        do {
            let item: FileDiff = try await api.read(path + "?id=\(id)")
            guard !Task.isCancelled, id == selected else { return }
            diff = item
            keep = item.keep
        } catch { if !Task.isCancelled { note = error.localizedDescription } }
    }

    private func apply(all: Bool) async {
        guard !editing else { return }
        editing = true
        defer { editing = false }
        do {
            let selection: [[String: Any]]
            if all {
                selection = files.filter { !$0.original }.map { ["id": $0.id, "revision": $0.revision, "keep": [Int]()] }
            } else if let diff, diff.id == selected {
                selection = [["id": diff.id, "revision": diff.revision, "keep": keep.sorted()]]
            } else { return }
            _ = try await api.request(path, "POST", ["files": selection])
            note = "已更新 \(selection.count) 个文件。"
            await refresh()
        } catch { note = error.localizedDescription }
    }
}

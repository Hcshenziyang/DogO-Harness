import SwiftUI

struct CheckpointButton: View {
    let api: API
    let chat: Int
    let run: Int
    @LocalState private var open = false

    var body: some View {
        Button { open = true } label: { Label("工作区检查点", systemImage: "clock.arrow.circlepath") }
            .sheet(isPresented: $open) {
                CheckpointSheet(api: api, path: "conversations/\(chat)/runs/\(run)/changes", run: run)
            }
    }
}

private struct CheckpointSheet: View {
    struct Entry: Identifiable, Decodable {
        let id: Int, path: String, original: Bool, applied: Bool
    }
    struct Files: Decodable { let changes: [Entry] }
    struct Edit: Identifiable, Decodable {
        let id: Int, old_line: Int, new_line: Int, before: String, after: String
    }
    struct Detail: Decodable {
        let id: Int, revision: Int, path: String, hunks: [Edit], keep: Set<Int>
        let before: String?, after: String?
    }
    let api: API
    let path: String
    let run: Int
    @Environment(\.dismiss) private var dismiss
    @LocalState private var files = [Entry]()
    @LocalState private var detail: Detail?
    @LocalState private var selected = Set<Int>()
    @LocalState private var busy = false
    @LocalState private var confirming = false
    @LocalState private var status = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("工作区检查点 · #\(run)").font(.headline)
            Text("仅包含本次运行记录的文件写入，不含命令或外部操作。勾选保留修改，取消勾选回退；不会改变对话。")
                .fixedSize(horizontal: false, vertical: true)
            HStack(alignment: .top) {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        ForEach(files) { item in
                            Button { Task { await load(item.id) } } label: {
                                VStack(alignment: .leading) {
                                    Text(verbatim: item.path).lineLimit(3)
                                    Text(item.original ? "原始版本" : item.applied ? "已应用" : "部分应用").font(.caption)
                                }.frame(maxWidth: .infinity, alignment: .leading).padding(6)
                                    .background(detail?.id == item.id ? Color.accentColor.opacity(0.16) : .clear)
                            }.buttonStyle(.plain)
                        }
                    }
                }.frame(width: 190)
                Divider()
                if let detail {
                    VStack(alignment: .leading) {
                        Text(verbatim: detail.path).bold().textSelection(.enabled)
                        if detail.before == nil { Text("新文件：全部回退将删除此文件。") }
                        if detail.after == nil { Text("删除记录：全部保留将删除此文件。") }
                        HStack {
                            Button("回退整份文件") { selected.removeAll() }
                            Button("保留全部修改") { selected = Set(detail.hunks.map(\.id)) }
                        }
                        ScrollView {
                            LazyVStack(alignment: .leading, spacing: 12) {
                                ForEach(detail.hunks) { edit in
                                    Toggle("保留 · 原第 \(edit.old_line) 行 → 新第 \(edit.new_line) 行", isOn: Binding(
                                        get: { selected.contains(edit.id) }, set: { value in
                                            if value { selected.insert(edit.id) } else { selected.remove(edit.id) }
                                        }))
                                    Text(verbatim: "− " + edit.before).foregroundStyle(Color.statusDanger)
                                    Text(verbatim: "+ " + edit.after).foregroundStyle(Color.statusSuccess)
                                    Divider()
                                }
                            }.font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                        }
                    }.frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            HStack {
                if busy { ProgressView().controlSize(.small) }
                Text(status).textSelection(.enabled)
                Spacer()
                Button("刷新") { Task { await load(detail?.id) } }
                Button("关闭") { dismiss() }
                Button("应用到文件…") { confirming = true }.disabled(detail == nil || detail?.keep == selected)
            }
        }
        .padding(20).frame(width: 730, height: 520).disabled(busy).interactiveDismissDisabled(busy)
        .task { await load(nil) }
        .alert("确认修改工作区文件？", isPresented: $confirming, presenting: detail) { file in
            Button("取消", role: .cancel) {}
            Button("确认写入", role: .destructive) { Task { await apply(file) } }
        } message: { file in
            let deleting = selected.isEmpty ? file.before == nil : file.after == nil
            Text("\(file.path)\n" + (deleting ? "将删除此文件。" : "将保留 \(selected.count) 处修改，回退 \(file.hunks.count - selected.count) 处。") + "文件若已被其他操作改动，将拒绝覆盖。")
        }
    }

    private func load(_ id: Int?, notice: String = "") async {
        busy = true; status = notice; detail = nil
        defer { busy = false }
        do {
            let list: Files = try await api.read(path)
            files = list.changes
            guard let next = id ?? files.first?.id else { status = "此轮没有文件记录"; return }
            let file: Detail = try await api.read(path + "?id=\(next)")
            detail = file; selected = file.keep
        } catch { status = notice + error.localizedDescription }
    }

    private func apply(_ file: Detail) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let pick: [String: Any] = ["id": file.id, "revision": file.revision, "keep": selected.sorted()]
            _ = try await api.request(path, "POST", ["confirm": true, "picks": [pick]])
            await load(file.id, notice: "文件已更新。")
        } catch { status = error.localizedDescription }
    }
}

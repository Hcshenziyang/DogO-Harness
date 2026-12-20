import SwiftUI

/// 文档编辑交给用户选择的 Markdown 编辑器。DogO 重新读取时检查修订，避免旧表单覆盖外部编辑。
struct DocumentShelf: View {
    let agent: Int
    @EnvironmentObject private var store: Workspace
    @LocalState private var scope = "agent"
    @LocalState private var names = [String]()
    @LocalState private var selected = ""
    @LocalState private var source = ""
    @LocalState private var issue: String?
    @LocalState private var newName = ""
    @LocalState private var creating = false

    private var directory: URL {
        let root = store.service.root.resolvingSymlinksInPath().appendingPathComponent("memory")
        switch scope {
        case "personal": return root.appendingPathComponent("personal")
        case "project": return root.appendingPathComponent("projects/\(store.project ?? 0)")
        default: return root.appendingPathComponent("agents/\(agent)")
        }
    }
    private var entry: String { scope == "project" ? "NOTES.md" : "MEMORY.md" }
    private var explanation: String {
        switch scope {
        case "personal": "只有在「模型与上下文」开启个人共享记忆的助手才会读取。"
        case "project": "仅当前项目中已开启项目笔记且具备读取权限的助手能使用。"
        default: "指令和私有记忆随此助手跨项目使用。允许写入记忆后，助手可维护自己的记忆和补充文档。"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 8) {
                scopePill("agent", "助手私有")
                scopePill("personal", "个人共享")
                if let project = store.folder {
                    scopePill("project", "项目 · " + project.name)
                }
                Spacer()
                Button { if checkDirectory() { NSWorkspace.shared.open(directory) } } label: {
                    Label("打开目录", systemImage: "folder")
                }
                .buttonStyle(SoftPillStyle())
                Button { newName = ""; creating = true } label: {
                    Label("新建文档", systemImage: "plus")
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                Button { refresh() } label: {
                    Image(systemName: "arrow.clockwise")
                }
                .buttonStyle(SoftPillStyle())
                .help("刷新")
            }

            Text(explanation + "入口文档随请求载入，其他 Markdown 文档按需读取。")
                .font(.callout)
                .foregroundStyle(Color.inkSecondary)
                .fixedSize(horizontal: false, vertical: true)

            if let issue { Text(issue).font(.callout).foregroundStyle(Color.clay) }

            HStack(spacing: 0) {
                ScrollView {
                    VStack(alignment: .leading, spacing: 3) {
                        ForEach(names, id: \.self) { name in
                            Button { select(name) } label: {
                                Label(name, systemImage: (name == entry || name == "INSTRUCTIONS.md") ? "bookmark.fill" : "doc.text")
                                    .font(.callout)
                                    .foregroundStyle(selected == name ? Color.clay : Color.ink)
                                    .help(name)
                            }.buttonStyle(RailButton(selected: selected == name, accent: true, compact: true))
                        }
                    }.padding(8)
                }
                .frame(width: 196)
                .background(Color.surfaceMuted)

                Divider().overlay(Color.hairline)

                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        Text(selected.isEmpty ? "未选择文档" : selected)
                            .font(.headline)
                            .lineLimit(1)
                        Spacer()
                        Button { edit() } label: {
                            Label("外部编辑", systemImage: "arrow.up.forward.app")
                        }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(selected.isEmpty)
                    }
                    Divider().overlay(Color.hairline)
                    ScrollView {
                        if source.isEmpty {
                            Text("文档为空，可用外部编辑器编写。")
                                .foregroundStyle(Color.inkSecondary)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .padding(.top, 8)
                        } else {
                            MarkdownText(source: source, showFooter: false)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }.padding(14)
            }
            .background(Color.surface, in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.hairline, lineWidth: 1))
            .clipShape(RoundedRectangle(cornerRadius: 12))

            Text(directory.path)
                .font(.caption.monospaced())
                .foregroundStyle(Color.inkSecondary)
                .textSelection(.enabled)
        }
        .task(id: directory) {
            if scope == "project", let pid = store.project { _ = try? await store.api.request("projects/\(pid)/notes") }
            if !Task.isCancelled { selected = ""; refresh() }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in refresh() }
        .alert("新建 Markdown 文档", isPresented: $creating) {
            TextField("文档名", text: $newName)
            Button("取消", role: .cancel) {}
            Button("创建") { create() }
        }
    }

    private func scopePill(_ key: String, _ title: String) -> some View {
        let active = scope == key
        return Button {
            scope = key
        } label: {
            Text(title)
                .font(.callout.weight(active ? .semibold : .regular))
                .foregroundStyle(active ? Color.clay : Color.inkSecondary)
                .padding(.horizontal, 11)
                .padding(.vertical, 5)
                .background(active ? Color.claySoft : Color.surface, in: Capsule())
                .overlay(Capsule().stroke(active ? Color.clayBorder : Color.hairline, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }

    private func checkDirectory() -> Bool {
        guard directory.resolvingSymlinksInPath().path == directory.path else {
            issue = "记忆目录包含符号链接，无法使用。"
            return false
        }
        return true
    }

    private func regular(_ url: URL) -> Bool {
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: url.path) else { return false }
        return attributes[.type] as? FileAttributeType == .typeRegular && (attributes[.referenceCount] as? NSNumber)?.intValue == 1
    }

    private func refresh() {
        guard checkDirectory() else { names = []; selected = ""; source = ""; return }
        do {
            let list = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: [.isRegularFileKey, .isSymbolicLinkKey], options: .skipsHiddenFiles)
            names = list.filter { url in
                url.pathExtension == "md" && regular(url)
            }.map(\.lastPathComponent).sorted()
            if let i = names.firstIndex(of: entry) { names.remove(at: i); names.insert(entry, at: 0) }
            select(names.contains(selected) ? selected : names.first ?? "")
        } catch { names = []; selected = ""; source = ""; issue = error.localizedDescription }
    }

    private func select(_ name: String) {
        selected = name; source = ""; issue = nil
        guard !name.isEmpty else { return }
        do {
            let url = directory.appendingPathComponent(name)
            guard checkDirectory(), regular(url) else { issue = "请刷新并选择普通 Markdown 文档。"; return }
            guard (try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? .max) <= 65536 else {
                throw Problem(error: "文档超过 64 KiB，请在外部打开。")
            }
            source = try String(contentsOf: url, encoding: .utf8)
        } catch { issue = error.localizedDescription }
    }

    private func create() {
        var title = newName.trimmingCharacters(in: .whitespacesAndNewlines)
        if title.hasSuffix(".md") { title = String(title.dropLast(3)) }
        guard !title.isEmpty, !title.hasPrefix("."), title.utf8.count <= 157,
              !["notes", "instructions", "memory"].contains(title.lowercased()),
              title.rangeOfCharacter(from: .controlCharacters) == nil, !title.contains(where: { "/:\\".contains($0) || $0.isNewline }) else {
            issue = "请填写有效文档名，不含路径或保留名。"; return
        }
        guard checkDirectory() else { return }
        let name = title + ".md"
        do {
            try Data("# \(title)\n\n".utf8).write(to: directory.appendingPathComponent(name), options: .withoutOverwriting)
            selected = name; refresh(); edit()
        } catch { issue = error.localizedDescription }
    }

    private func edit() {
        let url = directory.appendingPathComponent(selected)
        guard checkDirectory(), !selected.isEmpty, regular(url) else { issue = "文档不可用，请刷新。"; return }
        if !NSWorkspace.shared.open(url) { NSWorkspace.shared.activateFileViewerSelecting([url]) }
    }
}

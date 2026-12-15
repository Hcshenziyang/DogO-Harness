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
        VStack(alignment:.leading,spacing:14) {
            Picker("范围",selection:$scope) {
                Text("助手私有").tag("agent")
                Text("个人共享").tag("personal")
                if let project=store.folder { Text("项目 · " + project.name).tag("project") }
            }.labelsHidden().pickerStyle(.segmented)
            Text(explanation + "入口文档随请求载入，其他 Markdown 文档按需读取。")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal:false,vertical:true)
            HStack {
                Button("打开目录",systemImage:"folder") { if checkDirectory() { NSWorkspace.shared.open(directory) } }
                Button("新建文档",systemImage:"plus") { newName=""; creating=true }
                Spacer()
                Button("刷新",systemImage:"arrow.clockwise") { refresh() }
            }
            if let issue { Text(issue).foregroundStyle(Color.clay) }
            HStack(spacing:0) {
                ScrollView {
                    VStack(alignment:.leading,spacing:2) {
                        ForEach(names,id:\.self) { name in
                            Button { select(name) } label: {
                                Label(name,systemImage: (name==entry || name=="INSTRUCTIONS.md") ? "bookmark" : "doc.text")
                                    .font(.callout).help(name)
                            }.buttonStyle(RailButton(selected:selected==name))
                        }
                    }.padding(6)
                }.frame(width:190)
                Divider()
                VStack(alignment:.leading,spacing:10) {
                    HStack {
                        Text(selected).font(.headline).lineLimit(1)
                        Spacer()
                        Button("外部编辑") { edit() }.disabled(selected.isEmpty)
                    }
                    Divider()
                    ScrollView {
                        if source.isEmpty { Text("文档为空，可用外部编辑器编写。").foregroundStyle(.secondary) }
                        else { MarkdownText(source:source).frame(maxWidth:.infinity,alignment:.leading) }
                    }
                }.padding(14)
            }.background(.white,in:RoundedRectangle(cornerRadius:12))
            .overlay(RoundedRectangle(cornerRadius:12).stroke(Color.mist))
            Text(directory.path).font(.caption.monospaced()).foregroundStyle(.secondary).textSelection(.enabled)
        }
        .task(id:directory) {
            if scope == "project", let pid=store.project { _ = try? await store.api.request("projects/\(pid)/notes") }
            if !Task.isCancelled { selected=""; refresh() }
        }
        .onReceive(NotificationCenter.default.publisher(for:NSApplication.didBecomeActiveNotification)) { _ in refresh() }
        .alert("新建 Markdown 文档",isPresented:$creating) {
            TextField("文档名",text:$newName)
            Button("取消",role:.cancel) {}
            Button("创建") { create() }
        }
    }
    private func checkDirectory() -> Bool {
        guard directory.resolvingSymlinksInPath().path == directory.path else {
            issue="记忆目录包含符号链接，无法使用。"
            return false
        }
        return true
    }
    private func regular(_ url:URL) -> Bool {
        guard let attributes=try? FileManager.default.attributesOfItem(atPath:url.path) else { return false }
        return attributes[.type] as? FileAttributeType == .typeRegular && (attributes[.referenceCount] as? NSNumber)?.intValue == 1
    }
    private func refresh() {
        guard checkDirectory() else { names=[]; selected=""; source=""; return }
        do {
            let list=try FileManager.default.contentsOfDirectory(at:directory,includingPropertiesForKeys:[.isRegularFileKey,.isSymbolicLinkKey],options:.skipsHiddenFiles)
            names=list.filter { url in
                url.pathExtension == "md" && regular(url)
            }.map(\.lastPathComponent).sorted()
            if let i=names.firstIndex(of:entry) { names.remove(at:i); names.insert(entry,at:0) }
            select(names.contains(selected) ? selected : names.first ?? "")
        } catch { names=[]; selected=""; source=""; issue=error.localizedDescription }
    }
    private func select(_ name:String) {
        selected=name; source=""; issue=nil
        guard !name.isEmpty else {return}
        do {
            let url=directory.appendingPathComponent(name)
            guard checkDirectory(), regular(url) else { issue="请刷新并选择普通 Markdown 文档。"; return }
            guard (try url.resourceValues(forKeys:[.fileSizeKey]).fileSize ?? .max) <= 65536 else {
                throw Problem(error:"文档超过 64 KiB，请在外部打开。")
            }
            source=try String(contentsOf:url, encoding:.utf8)
        } catch { issue=error.localizedDescription }
    }
    private func create() {
        var title=newName.trimmingCharacters(in:.whitespacesAndNewlines)
        if title.hasSuffix(".md") { title=String(title.dropLast(3)) }
        guard !title.isEmpty, !title.hasPrefix("."), title.utf8.count<=157,
              !["notes","instructions","memory"].contains(title.lowercased()),
              title.rangeOfCharacter(from: .controlCharacters) == nil, !title.contains(where: {"/:\\".contains($0) || $0.isNewline}) else {issue="请填写有效文档名，不含路径或保留名。";return}
        guard checkDirectory() else { return }
        let name=title+".md"
        do {
            try Data("# \(title)\n\n".utf8).write(to:directory.appendingPathComponent(name),options:.withoutOverwriting)
            selected=name; refresh(); edit()
        } catch { issue=error.localizedDescription }
    }
    private func edit() {
        let url=directory.appendingPathComponent(selected)
        guard checkDirectory(), !selected.isEmpty, regular(url) else { issue="文档不可用，请刷新。"; return }
        if !NSWorkspace.shared.open(url) { NSWorkspace.shared.activateFileViewerSelecting([url]) }
    }
}

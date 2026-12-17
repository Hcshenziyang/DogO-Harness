import SwiftUI

private struct LocalSession: Decodable, Identifiable {
    let id: String, command: String, root: String, status: String
    let isolated: Bool, truncated: Bool
    let run_id: Int?, exit_code: Int?, output: String?
    var running: Bool { status == "running" || status == "stopping" }
    var label: String {
        ["running":"正在运行", "stopping":"正在停止", "stopped":"已停止", "revoked":"权限已撤回",
         "exited":"已退出 " + (exit_code.map(String.init) ?? "")][status] ?? status
    }
}

struct Terminals: View {
    let project: Int?
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var sessions: [LocalSession] = []
    @LocalState private var selected: String?
    @LocalState private var current: LocalSession?
    @LocalState private var command = ""
    @LocalState private var entry = ""
    @LocalState private var issue: String?
    @LocalState private var follow = true
    @LocalState private var launching = false
    private var path: String { project.map { "projects/\($0)/terminals" } ?? "terminals" }
    private var directory: String? {
        guard project != nil else { return "默认工作目录" }
        return store.spaces.first { $0.id == store.selectedSpace }?.root
    }
    private var canStart: Bool {
        !command.isEmpty && !launching && !store.loadingSpaces && !store.missingSpace && directory != nil
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Label("终端与后台服务", systemImage: "terminal").font(.title2.bold())
                Spacer()
                Text("关闭面板后继续运行，退出 DogO 时停止。").foregroundStyle(.secondary)
                Button("关闭") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            HStack {
                TextField("在当前工作目录执行命令", text: $command).font(.body.monospaced()).onSubmit { start() }
                Button("启动") { start() }.disabled(!canStart)
            }
            Text(directory ?? "请先选择工作目录")
                .font(.caption).foregroundStyle(.secondary)
            HStack {
                List(sessions, selection: $selected) { item in
                    VStack(alignment: .leading) {
                        Text(verbatim: item.command).font(.body.monospaced()).lineLimit(2)
                        Text(item.label + (item.run_id.map { " · #\($0)" } ?? "")).foregroundStyle(.secondary)
                    }.tag(item.id)
                }.frame(width: 210)
                VStack(alignment: .leading) {
                    if let session = current, session.id == selected {
                        HStack {
                            Text(session.isolated ? "隔离" : "宿主").bold()
                            Text(verbatim: session.root).lineLimit(1).truncationMode(.middle)
                            Spacer()
                            Toggle("跟随输出", isOn: $follow)
                            Button(session.running ? "停止" : "清除记录") {
                                act(session.running ? "stop" : "forget")
                            }
                        }
                        ScrollViewReader { reader in
                            ScrollView([.vertical, .horizontal]) {
                                VStack(alignment: .leading) {
                                    if session.truncated { Text("显示最近 128 KiB").foregroundStyle(.secondary) }
                                    Text(verbatim: (session.output ?? "").replacingOccurrences(of: "\r\n", with: "\n"))
                                        .textSelection(.enabled).fixedSize().font(.body.monospaced())
                                    Color.clear.frame(width: 1,height: 1).id("end")
                                }.padding(12)
                            }.frame(maxWidth: .infinity,maxHeight: .infinity,alignment: .topLeading)
                                .foregroundStyle(Color.white).background(Color.black.opacity(0.88),in: RoundedRectangle(cornerRadius: 8))
                                .onChange(of: session.output) { if follow { reader.scrollTo("end",anchor: .bottomLeading) } }
                        }
                        if session.running {
                            HStack {
                                TextField("向终端发送一行", text: $entry).onSubmit { act("input",entry+"\n") }
                                Button("发送") { act("input",entry+"\n") }
                                Button("Ctrl C") { act("input","\u{03}") }
                            }
                        }
                    } else { ContentUnavailableView("选择一个终端", systemImage: "terminal") }
                }
            }
            if let issue { Text(issue).foregroundStyle(.red) }
        }.textFieldStyle(.roundedBorder).padding(22).frame(width: 880,height: 550)
        .task {
            struct Listing: Decodable { let sessions: [LocalSession] }
            while !Task.isCancelled {
                do {
                    let data: Listing = try await store.api.read(path)
                    sessions = data.sessions
                    if selected == nil { selected = sessions.first?.id }
                    if let id = selected {
                        let result: LocalSession = try await store.api.read(path + "/" + id,"POST",["action":"read"])
                        if selected == id { current = result }
                    }
                } catch { if !Task.isCancelled { issue = error.localizedDescription } }
                try? await Task.sleep(for: .milliseconds(400))
            }
        }
    }
    private func start() {
        guard canStart else { return }
        var body: [String: Any] = ["command": command, "agent_id": store.receiver?.id ?? store.agent]
        if let workspace = store.selectedSpace, project != nil { body["workspace_id"] = workspace }
        launching = true
        Task {
            defer { launching = false }
            do {
                let item: LocalSession = try await store.api.read(path, "POST", body)
                command = ""; issue = nil; selected = item.id
            } catch { issue = error.localizedDescription }
        }
    }
    private func act(_ action: String, _ input: String = "") {
        guard let id = selected else { return }
        Task {
            do {
                _ = try await store.api.request(path + "/" + id,"POST",["action":action,"input":input])
                if action == "forget" { selected = nil; current = nil }
                entry = ""; issue = nil
            } catch { issue = error.localizedDescription }
        }
    }
}

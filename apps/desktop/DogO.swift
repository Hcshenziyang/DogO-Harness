import SwiftUI
import AppKit

extension Color {
    static let clay = Color(red: 0.81, green: 0.33, blue: 0.18)
    static let paper = Color(red: 0.997, green: 0.993, blue: 0.98)
    static let rail = Color(red: 0.958, green: 0.953, blue: 0.937)
    static let ink = Color(red: 0.16, green: 0.15, blue: 0.14)
    static let mist = Color.black.opacity(0.055)
}

struct Mark: View {
    var size: CGFloat = 24
    var body: some View {
        Canvas { ctx, rect in
            ctx.scaleBy(x: rect.width/48, y: rect.height/48)
            var loop = Path()
            loop.move(to: CGPoint(x: 10, y: 37))
            loop.addLine(to: CGPoint(x: 10, y: 11))
            loop.addQuadCurve(to: CGPoint(x: 16, y: 5), control: CGPoint(x: 10, y: 5))
            loop.addLine(to: CGPoint(x: 21, y: 5))
            loop.addCurve(to: CGPoint(x: 21, y: 43), control1: CGPoint(x: 48, y: 5), control2: CGPoint(x: 48, y: 43))
            loop.addLine(to: CGPoint(x: 10, y: 43))
            ctx.stroke(loop, with: .color(.clay), style: StrokeStyle(lineWidth: 7, lineCap: .round))
            ctx.fill(Path(ellipseIn: CGRect(x: 18, y: 19, width: 10, height: 10)), with: .color(.clay))
        }.frame(width: size, height: size).accessibilityHidden(true)
    }
}

@main
struct DogO: App {
    var body: some Scene {
        WindowGroup("DogO", id: "workspace") {
            StudioWindow()
        }
        .defaultSize(width: 1160, height: 770)
        .windowStyle(.hiddenTitleBar)
        .commands { StudioCommands(); UpdateCommands() }
    }
}

private struct StudioCommands: Commands {
    @FocusedObject var active: Workspace?
    @Environment(\.openWindow) private var openWindow
    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            Button("新建会话") { active?.select(nil,project:active?.project) }
                .keyboardShortcut("n").disabled(active == nil || active?.sending == true)
            Button("新建窗口") { openWindow(id:"workspace") }
                .keyboardShortcut("n",modifiers:[.command,.shift])
        }
    }
}

private struct StudioWindow: View {
    @StateObject private var store = Workspace()
    @SceneStorage("windowID") private var windowID = ""
    @MainActor private static var assigned = Set<String>()
    var body: some View {
        Studio().environmentObject(store).focusedSceneObject(store)
            .frame(minWidth: 820,minHeight: 540)
            .preferredColorScheme(.light).tint(.clay)
            .task {
                if windowID.isEmpty || Self.assigned.contains(windowID) {
                    windowID = Self.assigned.contains("main") ? UUID().uuidString : "main"
                }
                Self.assigned.insert(windowID)
                store.enableRestore(windowID)
                await store.connect()
                await store.maintainConnection()
            }
            .task { await Updater.shared.check(automatic:true) }
            .onReceive(store.objectWillChange) { store.saveSoon() }
            .onReceive(NotificationCenter.default.publisher(for:NSApplication.willTerminateNotification)) { _ in store.persist() }
            .onDisappear { store.closeWindow(); Self.assigned.remove(windowID) }
    }
}

enum Sheet: String, Identifiable {
    case settings = "设置", project = "新建项目", mcp = "MCP 服务", models = "全局模型"
    var id: String { rawValue }
}

struct RailButton: ButtonStyle {
    var selected = false
    func makeBody(configuration: Configuration) -> some View {
        Row(configuration: configuration, selected: selected)
    }
    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        let selected: Bool
        @LocalState var hover = false
        var body: some View {
            configuration.label.lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 10).frame(height: 35)
                .background(selected || hover || configuration.isPressed ? Color.mist : .clear, in: RoundedRectangle(cornerRadius: 8))
                .contentShape(Rectangle()).onHover { hover = $0 }
        }
    }
}

struct Studio: View {
    @EnvironmentObject var store: Workspace
    @LocalState private var sidebar = true
    @LocalState private var terminals = false
    @LocalState private var notes = false
    @LocalState private var followReply = true
    @LocalState private var panel: Sheet?
    @LocalState private var rename: Chat?
    @LocalState private var monitor = false
    @LocalState private var schedule = false
    @LocalState private var records = false
    @LocalState private var tracedRun: Int?
    @LocalState private var projectPriority = false
    @LocalState private var title = ""
    @LocalState private var deletion: Chat?
    private enum Focus { case search, composer }
    @FocusState private var focus: Focus?

    var body: some View {
        HStack(spacing: 0) {
            if sidebar {
                navigation.frame(width: 246).background(Color.rail.ignoresSafeArea())
                Rectangle().fill(Color.mist).frame(width: 1).ignoresSafeArea()
            }
            VStack(spacing: 0) {
                toolbar
                if store.active == nil {
                    Spacer()
                    HStack(spacing: 12) {
                        Mark(size: 34)
                        Text("今天想做点什么？").font(.system(size: 30, weight: .medium, design: .serif))
                    }.padding(.bottom, 26)
                } else {
                    transcript
                }
                composer.padding(.horizontal, 32).padding(.bottom, 24)
                if store.active == nil { Spacer() }
            }.frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .foregroundStyle(Color.ink).background(Color.paper.ignoresSafeArea())
        .sheet(isPresented: $records) {
            if let chat = store.active {
                RunHistoryView(api: store.api, conversationID: chat.id, children: store.history?.children ?? [], focusedRun: tracedRun)
            }
        }
        .sheet(isPresented: $monitor) { RunMonitor() }
        .sheet(isPresented: $schedule) { ConversationSchedule() }
        .sheet(isPresented: $notes) { if let project = store.project { ProjectNotes(project: project) } }
        .sheet(isPresented: $terminals) { Terminals(project: store.project) }
        .sheet(item: $panel) { item in
            Group {
                switch item {
                case .settings: SettingsCenter()
                default: SettingsPanel(item: item)
                }
            }.environmentObject(store)
        }
        .task(id: store.search) {
            do {
                try await Task.sleep(for: .milliseconds(180))
                await store.refreshList()
            } catch {}
        }
        .task(id: "\(store.online)-\(store.project ?? 0)-\(store.selectedSpace ?? 0)") { await store.refreshSkills() }
        .task(id: "\(store.online)-\(store.receiver?.id ?? 0)") { await store.refreshReceiver() }
        .alert("重命名会话", isPresented: showing($rename)) {
            TextField("标题", text: $title)
            Button("取消", role: .cancel) {}
            Button("保存") { if let chat = rename { Task { await store.change(chat, ["title": title]) } } }
        }
        .alert("永久删除这段会话？", isPresented: showing($deletion)) {
            Button("取消", role: .cancel) {}
            Button("删除", role: .destructive) { if let chat = deletion { Task { await store.change(chat, nil) } } }
        }
        .onChange(of: store.active?.id) { _, _ in focus = .composer }
        .onChange(of: store.sending) { _, sending in
            if !sending { focus = .composer }
        }
        .task { await Task.yield(); focus = .composer }
    }

    private func showing(_ chat: Binding<Chat?>) -> Binding<Bool> {
        Binding(get: { chat.wrappedValue != nil }, set: { if !$0 { chat.wrappedValue = nil } })
    }

    @LocalState private var projectsOpen = true
    private var projectList: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Button { projectsOpen.toggle() } label: {
                    Label("项目", systemImage: projectsOpen ? "chevron.down" : "chevron.right")
                }
                Spacer()
                Button { panel = .project } label: { Image(systemName: "plus") }
                    .help("新建项目").disabled(!store.online || store.sending)
            }.font(.caption.bold()).foregroundStyle(.secondary).padding(10)
            if projectsOpen {
                ForEach(store.projects) { folder in
                    Button { store.select(nil, project: folder.id) } label: {
                        HStack {
                            Image(systemName: "folder").foregroundStyle(Color.clay)
                            Text(folder.name)
                            Spacer()
                            Image(systemName: "chevron.right").font(.caption2).foregroundStyle(.secondary)
                        }
                    }.buttonStyle(RailButton()).help(folder.workspace_root ?? folder.name)
                }
                if store.projects.isEmpty {
                    Button { panel = .project } label: { Label("添加工作目录", systemImage: "folder.badge.plus") }
                        .buttonStyle(RailButton()).disabled(!store.online || store.sending)
                }
            }
        }
    }

    private var navigation: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Mark()
                Text("DogO").font(.system(size: 19, weight: .semibold, design: .rounded))
                Spacer()
                Button { sidebar = false } label: { Image(systemName: "sidebar.left") }.help("收起侧栏")
            }.padding(.horizontal, 10).padding(.vertical, 12)
            Button { store.select(nil, project: store.project); focus = .composer } label: {
                HStack {
                    Label(store.project == nil ? "新建会话" : "新建项目会话", systemImage: "square.and.pencil")
                    Spacer()
                    Text("⌘ N").font(.caption).foregroundStyle(.secondary)
                }.padding(.horizontal, 11).frame(height: 36)
                    .background(Color.clay.opacity(0.11), in: RoundedRectangle(cornerRadius: 9))
            }.foregroundStyle(Color.clay).disabled(store.sending)
            HStack {
                Image(systemName: "magnifyingglass")
                TextField(store.project == nil ? "搜索普通会话" : "搜索项目会话", text: $store.search).textFieldStyle(.plain).focused($focus, equals: .search)
                if !store.search.isEmpty { Button { store.search = "" } label: { Image(systemName: "xmark.circle.fill") } }
                else { Text("⌘ F").font(.caption) }
            }.padding(10).foregroundStyle(.secondary)
            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    if store.project == nil {
                        projectList
                    } else {
                        Button { store.select(nil) } label: {
                            Label("返回普通会话", systemImage: "chevron.left")
                        }.buttonStyle(RailButton()).foregroundStyle(.secondary)
                        HStack {
                            Image(systemName: "folder.fill").foregroundStyle(Color.clay)
                            Text(store.folder?.name ?? "当前项目").font(.headline).lineLimit(1)
                            Spacer()
                            if let project = store.folder {
                                Button("项目排队优先级", systemImage: "arrow.up.arrow.down") { projectPriority = true }
                                    .labelStyle(.iconOnly).buttonStyle(.plain).help("项目排队优先级")
                                    .popover(isPresented: $projectPriority) {
                                        ProjectPriority(api: store.api, project: project)
                                    }
                            }
                        }.padding(10)
                    }
                    Divider().padding(.horizontal, 10).padding(.vertical, 8)
                    let running = store.tasks.filter { $0.chat.project_id == store.project }
                    HStack {
                        Text(store.project == nil ? "普通会话" : "项目会话")
                        Spacer()
                        Text("\(store.chats.count)").monospacedDigit()
                    }.font(.caption.bold()).foregroundStyle(.secondary).padding(10)
                    let matches = conversationRows(running)
                    ForEach(matches) { chat in
                        Button { store.select(chat) } label: {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(chat.title).lineLimit(1)
                                if let task = running.first(where: { $0.chat.id == chat.id }) {
                                    Text(store.activityLabel(task)).font(.caption).lineLimit(1)
                                        .foregroundStyle(task.pending || task.question == true ? Color.clay : .secondary)
                                }
                            }
                        }
                            .buttonStyle(RailButton(selected: store.active?.id == chat.id))
                            .contextMenu { actions(chat) }
                    }
                    if matches.isEmpty {
                        Text(store.search.isEmpty ? "暂无会话" : "没有匹配的会话").foregroundStyle(.secondary).font(.callout).padding(10)
                    }
                }
            }.disabled(store.sending)
            Divider().padding(.bottom, 5)
            Button { monitor = true } label: {
                HStack(spacing: 10) {
                    Image(systemName: "waveform.path.ecg").font(.title3)
                    Text("运行监视").font(.body.weight(.medium))
                    Spacer()
                    if !store.tasks.isEmpty {
                        Text(store.tasks.count.formatted()).monospacedDigit()
                            .foregroundStyle(store.tasks.contains { $0.pending || $0.question == true } ? Color.orange : Color.accentColor)
                    } else { Text("⌘ J").font(.caption).foregroundStyle(.secondary) }
                }
            }.buttonStyle(RailButton()).keyboardShortcut("j").accessibilityLabel("运行监视")
            Button { panel = .settings } label: {
                HStack(spacing: 10) {
                    Image(systemName:"gearshape").font(.title3)
                    Text("设置").font(.body.weight(.medium))
                    Spacer()
                    Text("⌘ ,").font(.caption).foregroundStyle(.secondary)
                }
            }.buttonStyle(RailButton()).keyboardShortcut(",").disabled(store.sending)
            Button { Task { await store.connect() } } label: {
                HStack {
                    Circle().fill(store.online ? Color.green : Color.orange).frame(width: 7, height: 7)
                    Text(store.connecting ? "正在连接" : store.online ? "Rust 服务已连接" : "本地服务未连接").font(.callout)
                    Spacer()
                    Image(systemName: "arrow.clockwise").font(.caption)
                }.foregroundStyle(.secondary).padding(10)
            }.disabled(store.connecting || store.sending).help("重新连接服务")
        }.buttonStyle(.plain).padding(.horizontal, 12).padding(.bottom, 12)
    }

    private func conversationRows(_ running: [LiveTask]) -> [Chat] {
        guard store.search.isEmpty else { return store.chats }
        var seen = Set<Int>()
        return (running.map(\.chat) + store.chats).filter { seen.insert($0.id).inserted }
    }

    @ViewBuilder func actions(_ chat: Chat) -> some View {
        if store.active?.id == chat.id {
            Button("会话执行记录", systemImage: "clock.arrow.circlepath") { tracedRun = nil; records = true }
            Button("会话计划", systemImage: "calendar.badge.clock") { schedule = true }
        }
        Button("重命名") { title = chat.title; rename = chat }
        Menu("交接给") {
            ForEach(store.agents.filter { $0.id != chat.default_agent_id }) { choice in
                Button(choice.displayName(in: store.models)) { Task { await store.change(chat, ["default_agent_id": choice.id]) } }
            }
        }.disabled(store.agents.count < 2)
        Divider()
        Button("删除会话", role: .destructive) { deletion = chat }
    }

    private var toolbar: some View {
        HStack(spacing: 14) {
            if !sidebar { Button { sidebar = true } label: { Image(systemName: "sidebar.left") } }
            Text(store.active?.title ?? "新会话").font(.headline).lineLimit(1)
            Spacer()
            if let chat = store.active {
                Menu { actions(chat) } label: { Image(systemName: "ellipsis") }
                    .menuStyle(.borderlessButton).fixedSize().disabled(store.sending)
            }
            if store.project != nil {
                Button { notes = true } label: { Image(systemName: "book") }.help("项目笔记")
            }
            Button { terminals = true } label: { Image(systemName: "terminal") }
                .keyboardShortcut("t", modifiers: [.command,.shift]).help("终端与后台服务")
            OpenHTML()
            Button { sidebar = true; focus = .search } label: { Image(systemName: "magnifyingglass") }
                .keyboardShortcut("f").help("搜索标题和消息")
        }.buttonStyle(.plain).padding(.horizontal, 23).frame(height: 48)
    }

    private var inferenceMenu: some View {
        let prefs = store.receiverProfile?.id == store.receiver?.id ? store.receiverProfile?.preferences : nil
        let config = store.inference ?? Inference(model: store.receiver?.model ?? "", effort: prefs?.effort ?? "", quick: prefs?.quick ?? false)
        let levels = store.models.first { $0.id == config.model }?.efforts ?? []
        let label = config.quick ? "快速" : config.effort.isEmpty ? "默认" : "思考 " + effortName(config.effort)
        return Menu {
            Button("使用助手默认设置") { store.inference = nil }
            Section("仅本次发送 · 主助手") {
                ForEach(store.models) { model in
                    Button((model.id == config.model ? "✓  " : "") + model.label) {
                        store.inference = Inference(model: model.id)
                    }
                }
            }
            Section("回复模式") {
                Button("默认") { store.inference = Inference(model: config.model) }
                Button("快速回复") { store.inference = Inference(model: config.model, quick: true) }
                ForEach(levels, id: \.self) { effort in
                    Button("思考 · " + effortName(effort)) {
                        store.inference = Inference(model: config.model, effort: effort)
                    }
                }
            }
        } label: {
            Text("本轮 · " + label)
                .foregroundStyle(store.inference == nil ? Color.ink.opacity(0.73) : Color.clay)
        }.menuStyle(.borderlessButton).fixedSize().help("仅为本轮选择模型和思考模式，发送后恢复助手设置")
    }

    private func insertTextFile() {
        let picker = NSOpenPanel()
        picker.prompt = "插入文本"
        picker.message = "所选文件内容会加入可编辑的草稿，发送时将交给所选模型。"
        if picker.runModal() == .OK, let file = picker.url {
            do { try store.insertText(file); focus = .composer }
            catch { store.report(error) }
        }
    }

    private var skillMenu: some View {
        let skills = store.usableSkills
        let title = skills.isEmpty ? "技能" : "技能 \(skills.count)"
        return Menu {
            ForEach(skills) { skill in
                let prefix = skill.kind == "workflow" ? "流程 · " : ""
                let caption = "\(prefix)$\(skill.name)  \(skill.description.prefix(42))"
                Button(caption) {
                    store.insertSkill(skill)
                    focus = .composer
                }
            }
            Divider()
            if skills.isEmpty { Text("请在设置中绑定技能") }
            Button("刷新技能") { Task { await store.refreshSkills() } }
        } label: { Label(title, systemImage: "sparkles") }
            .menuStyle(.borderlessButton).fixedSize()
    }

    @ViewBuilder private var composerOptions: some View {
        HStack(spacing: 14) {
            Button(action: insertTextFile) { Image(systemName: "paperclip") }
                .help("把文本文件插入草稿").accessibilityLabel("插入文本文件")
            inferenceMenu
            skillMenu
            Spacer()
            if store.workflowAvailable || store.useWorkflow {
                Toggle("协作流程", isOn: $store.useWorkflow).toggleStyle(.switch).controlSize(.small)
            }
        }.font(.callout).buttonStyle(.plain).foregroundStyle(Color.ink.opacity(0.73))
            .disabled(!store.online || store.sending)
        if store.useWorkflow, store.workflowAvailable, let profile = store.receiverProfile {
            Text(flowLabel(profile)).font(.callout).foregroundStyle(Color.clay)
        }
    }

    private func flowLabel(_ profile: Agent) -> String {
        if profile.preferences?.auto_split == true { return "自动拆分 → 独立执行与合并 → " + profile.name + " 复核" }
        var groups: [String] = []
        for stage in profile.preferences?.workflow ?? [] {
            let name = (stage.temporary?.role ?? store.agents.first { $0.id == stage.agent_id }?.name ?? "未知助手") + (stage.read_only ? "（只读）" : "")
            if stage.parallel == true && !groups.isEmpty { groups[groups.count - 1] += " + " + name }
            else { groups.append(name) }
        }
        return (groups + [profile.name]).joined(separator: "  →  ")
    }

    private var composer: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let issue = store.issue {
                HStack {
                    Text(issue).font(.callout).lineLimit(4).textSelection(.enabled)
                    Spacer()
                    if !store.online {
                        Button("重新连接") { Task { await store.connect() } }.disabled(store.connecting || store.sending)
                    } else if !store.draft.isEmpty {
                        Button("检查草稿") { focus = .composer; store.issue = nil }
                    }
                    Button { store.issue = nil } label: { Image(systemName: "xmark") }.buttonStyle(.plain)
                }.foregroundStyle(Color.clay)
            }
            VStack(alignment: .leading, spacing: 12) {
                composerOptions
                if store.project == nil {
                    Label("未选择项目，本轮使用默认工作目录。", systemImage: "folder")
                        .font(.caption).foregroundStyle(.secondary)
                } else if !store.loadingSpaces && store.selectedSpace == nil {
                    Label("未选工作目录，本轮无法使用项目文件、项目技能和命令。", systemImage: "folder.badge.questionmark")
                        .font(.caption).foregroundStyle(Color.clay)
                }
                TextField(store.history?.progress.turns.first?.acceptsGuidance == true
                    ? "补充要求后点「引导本轮」，回车排队发送…" : "描述任务，或提出问题…", text: $store.draft, axis: .vertical)
                    .textFieldStyle(.plain).lineLimit(3...10).font(.system(size: 16))
                    .focused($focus, equals: .composer).disabled(store.sending)
                    .onKeyPress(.return, phases: .down) { key in
                        guard !key.modifiers.contains(.shift),
                              (NSApp.keyWindow?.firstResponder as? NSTextView)?.hasMarkedText() != true else { return .ignored }
                        Task { await store.submit() }
                        return .handled
                    }
                    .padding(.horizontal, 5)
                HStack(spacing: 12) {
                    Menu {
                        Button("新建项目") { panel = .project }
                        Button("无项目") { store.select(nil) }
                        ForEach(store.projects) { folder in
                            Button(folder.name) { store.select(nil, project: folder.id) }
                        }
                    } label: { Label(store.folder?.name ?? "选择项目", systemImage: "folder") }
                        .disabled(!store.online || store.active != nil || store.sending)
                    if let project = store.project {
                        Menu {
                            if store.missingSpace && store.spaces.isEmpty {
                                Button("不使用工作目录，继续聊天") { store.missingSpace = false }
                            }
                            ForEach(store.spaces) { space in
                                Button(space.root) { store.selectedSpace = space.id }
                            }
                            Button("关联目录…") {
                                let picker = NSOpenPanel()
                                picker.canChooseDirectories = true
                                picker.canChooseFiles = false
                                guard picker.runModal() == .OK, let url = picker.url else { return }
                                Task {
                                    do {
                                        let space: FileWorkspace = try await store.api.read("projects/\(project)/workspaces", "POST", ["root": url.path])
                                        await store.refreshSpaces()
                                        if store.project == project { store.selectedSpace = space.id }
                                    } catch { store.report(error) }
                                }
                            }
                            if let id = store.selectedSpace {
                                Button("解除此目录关联") {
                                    Task {
                                        do {
                                            _ = try await store.api.request("projects/\(project)/workspaces/\(id)", "DELETE")
                                            await store.refreshSpaces()
                                        } catch { store.report(error) }
                                    }
                                }
                            }
                        } label: {
                            Text(store.spaceLabel).lineLimit(1).truncationMode(.middle)
                        }.disabled(!store.online || store.sending || store.loadingSpaces)
                    }
                    Spacer()
                    Menu {
                        if store.active != nil {
                            Button("默认助手") { store.recipient = nil; store.useWorkflow = false; store.inference = nil }
                        }
                        ForEach(store.agents) { choice in
                            Button(choice.displayName(in: store.models)) {
                                if store.active == nil { store.select(nil, agent: choice.id, project: store.project) }
                                else { store.recipient = choice.id; store.useWorkflow = false; store.inference = nil }
                            }
                        }
                    } label: {
                        let current = store.agents.first { $0.id == store.recipient } ?? store.selected
                        let display = current?.displayName(in: store.models, override: store.inference?.model)
                        Text(display ?? store.inference.map { "助手 · " + $0.model } ?? "默认助手")
                            .lineLimit(1).truncationMode(.middle)
                    }.disabled(!store.online || store.sending)
                    turnActions
                }.menuStyle(.borderlessButton).tint(Color.ink.opacity(0.78))
            }
            .padding(16).background(.white, in: RoundedRectangle(cornerRadius: 20))
            .overlay(RoundedRectangle(cornerRadius: 20).stroke(Color.black.opacity(focus == .composer ? 0.19 : 0.12)))
            .shadow(color: .black.opacity(0.045), radius: 10, y: 4)
        }.frame(maxWidth: 850)
    }

    @ViewBuilder private var turnActions: some View {
        let queueing = store.history?.progress.turns.isEmpty == false
        if let turn = store.history?.progress.turns.first {
            if turn.acceptsGuidance {
                Button { Task { await store.steer(turn) } } label: {
                    Label("引导本轮", systemImage: "arrow.turn.up.right")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(Color.clay).fixedSize()
                        .padding(.horizontal, 11).frame(height: 32)
                        .background(Color.clay.opacity(0.09), in: Capsule())
                }.buttonStyle(.plain).disabled(!store.canSteer)
                    .help("补充给本轮主助手，在下一次推理时生效。已开始的操作不会回滚。")
            }
            Button { Task { await store.stop(turn) } } label: {
                Image(systemName: "stop.fill").font(.system(size: 13))
                    .frame(width: 33, height: 33).foregroundStyle(.white)
                    .background(Color.ink, in: Circle())
            }.buttonStyle(.plain).disabled(turn.status == "stopping")
                .help(turn.status == "queued" ? "撤回排队消息" : "停止生成，保留已生成的内容")
                .accessibilityLabel(turn.status == "queued" ? "撤回排队消息" : "停止生成")
        }
        Button { Task { await store.submit() } } label: {
            HStack(spacing: 4) {
                if queueing { Text("排队").font(.system(size: 13, weight: .medium)) }
                Image(systemName: "arrow.up").font(.system(size: 16, weight: .semibold))
            }.fixedSize().padding(.horizontal, queueing ? 10 : 0)
                .frame(minWidth: 33, minHeight: 33).foregroundStyle(.white)
                .background(Color.clay.opacity(store.canSend ? 1 : 0.45), in: Capsule())
        }.buttonStyle(.plain).disabled(!store.canSend)
            .help(queueing ? "排队发送，当前任务结束后再处理" : "发送消息，Shift 加回车换行")
            .accessibilityLabel(queueing ? "排队发送" : "发送消息")
    }

    private func traceButton(_ id: Int) -> some View {
        Button("执行追踪", systemImage: "chart.bar.xaxis") {
            tracedRun = id
            records = true
        }.buttonStyle(.plain).foregroundStyle(Color.clay)
    }

    private func progressLine(_ turn: Turn) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if let note = turn.command == nil ? turn.commentary : turn.partial ?? turn.commentary {
                Text(verbatim: note).font(.callout).foregroundStyle(.secondary)
                    .textSelection(.enabled).lineLimit(4).help(note)
                    .padding(.leading, 10)
                    .overlay(alignment: .leading) { Capsule().fill(Color.clay.opacity(0.42)).frame(width: 2) }
            }
            HStack(spacing: 10) {
                if turn.collaboration == nil {
                    ProgressView().controlSize(.small)
                    Text(progressTitle(turn)).lineLimit(1).foregroundStyle(.secondary)
                }
                traceButton(turn.id)
                if turn.collaboration == nil && turn.command == nil && turn.pausing != true {
                    Menu {
                        Button("当前步骤结束后暂停", systemImage: "pause.circle") {
                            Task { await store.control(turn.id, action: "pause") }
                        }
                    } label: { Image(systemName: "ellipsis") }
                        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                        .accessibilityLabel("任务操作")
                }
            }.font(.caption)
        }
    }

    private func progressTitle(_ turn: Turn) -> String {
        if turn.pausing == true { return "当前步骤结束后暂停" }
        if turn.command?.pending == true { return "等待审批" }
        if let action = turn.activity {
            if action.kind == "model" { return turn.partial == nil ? "正在思考" : "正在回复" }
            return runStepTitle(action.kind, action.name)
        }
        return "正在处理"
    }

    private var transcript: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 24) {
                    if store.loading { ProgressView().controlSize(.small) }
                    if let history = store.history {
                        if history.earlier != nil {
                            Button(store.loadingEarlier ? "正在加载…" : "加载更早的 30 轮对话") {
                                followReply = false
                                Task { await store.loadEarlier() }
                            }.disabled(store.loadingEarlier).frame(maxWidth:.infinity)
                        }
                        ForEach(history.messages.indices, id: \.self) { index in
                            let message = history.messages[index]
                            if let result = message.result { commandResult(message.content, result) }
                            else if message.role == "user" {
                                VStack(alignment: .trailing, spacing: 4) {
                                    question(message.content, steering: message.steering)
                                    HStack(spacing: 12) {
                                        CopyButton(text: message.content)
                                        Button {
                                            store.draft = message.content
                                            store.recipient = message.agent_id
                                            store.inference = nil
                                            store.useWorkflow = false
                                            focus = .composer
                                        } label: { Image(systemName: "pencil") }
                                            .buttonStyle(.plain).disabled(store.sending || !store.draft.isEmpty)
                                            .help("放入空草稿，编辑后作为新消息发送")
                                    }.foregroundStyle(.secondary).padding(.trailing, 12)
                                }
                                if let summary = message.collaboration {
                                    CollaborationCard(chat: history.conversation.id, summary: summary).id("collaboration-\(summary.id)")
                                }
                            }
                            else {
                                reply(message.content, agent: message.agent_id, stopped: message.status == "cancelled")
                            }
                        }
                        if history.progress.turns.isEmpty {
                            if let paused = history.paused {
                                question(paused.message)
                                HStack(spacing: 12) {
                                    Label(paused.unknown ? "已暂停 · 请核对未知结果" : "已暂停", systemImage: "pause.circle.fill")
                                        .foregroundStyle(.secondary)
                                    traceButton(paused.id)
                                    if !paused.unknown {
                                        Button("恢复执行") { Task { await store.control(paused.id, action: "resume") } }
                                    }
                                }.font(.callout)
                            }
                            if let recovery = history.recovery {
                                if let text = recovery.message { question(text) }
                                CollaborationCard(chat: history.conversation.id, summary: recovery).id("collaboration-\(recovery.id)")
                            }
                        }
                        ForEach(history.progress.turns) { turn in
                            question(turn.message)
                            ForEach(Array((turn.steering ?? []).enumerated()), id: \.offset) { _, item in
                                question(item.message, steering: item.pending ? "pending" : "applied")
                            }
                            if let summary = turn.collaboration {
                                CollaborationCard(chat: history.conversation.id, summary: summary).id("collaboration-\(summary.id)")
                            }
                            if turn.status == "running" {
                                progressLine(turn)
                            }
                            if let command = turn.command {
                                approvalPanel(command, turn: turn)
                            } else if let partial = turn.partial {
                                reply(partial, agent: turn.agent_id, generating: true)
                            } else if turn.collaboration == nil && turn.status != "running" {
                                HStack {
                                    ProgressView().controlSize(.small)
                                    Text(turn.status == "queued" ? "排队中" : "正在停止")
                                    if turn.status == "queued" {
                                        Button("撤回") { Task { await store.stop(turn) } }
                                    }
                                }
                            }
                        }
                    }
                    Color.clear.frame(height: 1).id("bottom")
                }.frame(maxWidth: 726).padding(.horizontal, 32).padding(.vertical, 14)
                    .frame(maxWidth: .infinity)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { _ in
                        if followReply { proxy.scrollTo("bottom", anchor: .bottom) }
                    }
            }
            .modifier(TrackBottom(follow: $followReply))
            .onAppear { followReply = true }
            .onChange(of: store.history?.messages.count) { old, _ in
                if old == nil || followReply { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .onChange(of: store.history?.progress.turns.count) { _, count in
                if let count, count > 0 { followReply = true }
                if followReply { proxy.scrollTo("bottom", anchor: .bottom) }
            }
            .overlay(alignment: .bottom) {
                if !followReply {
                    Button {
                        followReply = true
                        proxy.scrollTo("bottom", anchor: .bottom)
                    } label: {
                        Image(systemName: "arrow.down").frame(width: 30, height: 30)
                            .background(.regularMaterial, in: Circle())
                    }.buttonStyle(.plain).help("回到最新消息").padding(.bottom, 10)
                }
            }
        }.id(store.active?.id)
    }

    private func commandResult(_ command: String, _ result: CommandResult) -> some View {
        DisclosureGroup {
            VStack(alignment: .leading, spacing: 8) {
                Text(verbatim: command).bold()
                if let error = result.error { Text(verbatim: error).foregroundStyle(Color.clay) }
                if let out = result.stdout, !out.isEmpty { Text(verbatim: out) }
                if let err = result.stderr, !err.isEmpty { Text(verbatim: err).foregroundStyle(Color.clay) }
                if result.truncated == true { Text("输出已截断").foregroundStyle(.secondary) }
            }.font(.system(size: 13, design: .monospaced)).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading).padding(.top, 8)
        } label: {
            HStack {
                Image(systemName: "terminal")
                Text(verbatim: command).lineLimit(1).font(.system(size: 13, design: .monospaced))
                Spacer()
                Text(result.exit_code.map { "退出码 \($0)" } ?? (result.error == nil ? "已终止" : "命令未完成"))
                    .foregroundStyle(.secondary).fixedSize()
            }
        }.padding(12).background(Color.rail, in: RoundedRectangle(cornerRadius: 10))
    }

    private func approvalPanel(_ command: ApprovalRequest, turn: Turn) -> some View {
        let agent = store.agents.first { $0.id == (command.agent_id ?? turn.agent_id) }
        let actor = command.temporary_role.map { "临时助手「\($0)」" } ?? agent?.name ?? "当前助手"
        let recipient = actor + " · " + (command.model ?? turn.inference?.model ?? agent?.model ?? "")
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Label(command.title, systemImage: command.kind == .tool ? "wrench.and.screwdriver" : "terminal")
                    .font(.headline)
                if !command.pending { ProgressView().controlSize(.small) }
            }
            if let target=command.target { Text(verbatim:target).foregroundStyle(Color.clay).textSelection(.enabled) }
            if let directory = command.directory {
                Text(verbatim: "工作目录  " + directory)
                    .font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
            }
            if let rule = command.rule {
                Text(verbatim: "工具策略 · \(rule) · 仅限本次").font(.caption).foregroundStyle(Color.clay)
            }
            let payload = Text(verbatim: command.arguments ?? command.command ?? "")
                .font(.system(size: 14, design: .monospaced))
                .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading).padding(12)
            ViewThatFits(in: .vertical) {
                payload
                ScrollView { payload }.frame(height: 220)
            }.frame(maxHeight: 220).background(.white, in: RoundedRectangle(cornerRadius: 8))
            if command.pending {
                if command.temporary_role != nil && !command.once {
                    Text("共用核心助手「\(agent?.name ?? "当前助手")」的授权，重复放行也适用于该助手。")
                        .font(.caption).foregroundStyle(Color.clay)
                }
                Text(verbatim: command.notice + "输出返回给 " + recipient + "。")
                    .font(.callout).foregroundStyle(.secondary)
                HStack {
                    Spacer()
                    Button("拒绝") { Task { await store.decide(turn, allow: false) } }
                    if !command.once { Menu("临时允许相同命令") {
                        Button("本次任务 · 最长 30 分钟") { Task { await store.decide(turn, allow: true, scope: "task") } }
                        Button("此会话 · 1 小时") { Task { await store.decide(turn, allow: true, scope: "session") } }
                        Button("当前目录 · 24 小时") { Task { await store.decide(turn, allow: true, scope: "workspace") } }
                    }.fixedSize() }
                    Button("允许这一次") { Task { await store.decide(turn, allow: true) } }
                        .buttonStyle(.borderedProminent)
                }.disabled(store.deciding != nil)
            }
        }.padding(16).background(Color.rail, in: RoundedRectangle(cornerRadius: 12))
    }

    private func reply(_ text: String, agent: Int?, generating: Bool = false, stopped: Bool = false) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                Mark(size: 17)
                Text(store.agents.first { $0.id == agent }?.name ?? "DogO").bold()
            }
            if !text.isEmpty { MarkdownText(source: text, streaming: generating) }
            if stopped {
                Label(text.isEmpty ? "已停止，尚未生成回复" : "已停止 · 回复未完成", systemImage: "stop.circle")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    func question(_ value: String, steering: String? = nil) -> some View {
        VStack(alignment: .trailing, spacing: 5) {
            if let steering {
                Label(steering == "pending" ? "引导本轮 · 等待生效" :
                      steering == "unapplied" ? "引导本轮 · 未生效" : "已加入本轮", systemImage: "arrow.turn.up.right")
                    .font(.caption).foregroundStyle(.secondary)
            }
            Text(value).font(.system(size: 15)).textSelection(.enabled).lineSpacing(4)
                .padding(.vertical, 11).padding(.horizontal, 16)
                .background(Color.rail, in: RoundedRectangle(cornerRadius: 16))
        }.padding(.leading, 60).frame(maxWidth: .infinity, alignment: .trailing)
    }
}

private struct TrackBottom: ViewModifier {
    @Binding var follow: Bool

    func body(content: Content) -> some View {
        if #available(macOS 15, *) {
            // 内容变高也会改变距底部的距离。仅用户主动滚动时暂停跟随。
            content.onScrollPhaseChange { _, phase, context in
                switch phase {
                case .interacting, .tracking, .decelerating:
                    follow = false
                case .idle:
                    let geometry = context.geometry
                    follow = geometry.contentSize.height - geometry.visibleRect.maxY < 64
                default: break
                }
            }
        } else {
            content
        }
    }
}

struct CopyButton: View {
    let text: String
    @LocalState private var copied = false
    var body: some View {
        Button {
            NSPasteboard.general.clearContents()
            copied = NSPasteboard.general.setString(text, forType: .string)
            Task { try? await Task.sleep(for: .seconds(1.5)); copied = false }
        } label: { Image(systemName: copied ? "checkmark" : "doc.on.doc") }
            .buttonStyle(.plain).foregroundStyle(.secondary).help("复制").accessibilityLabel(copied ? "已复制" : "复制")
    }
}

// 使用属性包装器，兼容仅安装 Command Line Tools 的 SDK。
typealias LocalState<Value> = SwiftUI.State<Value>

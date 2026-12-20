import SwiftUI
import AppKit

struct Mark: View {
    var size: CGFloat = 24
    var body: some View {
        Canvas { ctx, rect in
            ctx.scaleBy(x: rect.width / 48, y: rect.height / 48)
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
        .defaultSize(width: 1180, height: 780)
        .windowStyle(.hiddenTitleBar)
        .commands { StudioCommands(); UpdateCommands() }
    }
}

private struct StudioCommands: Commands {
    @FocusedObject var active: Workspace?
    @Environment(\.openWindow) private var openWindow
    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            Button("新建会话") { active?.select(nil, project: active?.project) }
                .keyboardShortcut("n").disabled(active == nil || active?.sending == true)
            Button("新建窗口") { openWindow(id: "workspace") }
                .keyboardShortcut("n", modifiers: [.command, .shift])
        }
    }
}

private struct StudioWindow: View {
    @StateObject private var store = Workspace()
    @SceneStorage("windowID") private var windowID = ""
    @MainActor private static var assigned = Set<String>()
    var body: some View {
        Studio().environmentObject(store).focusedSceneObject(store)
            .frame(minWidth: 820, minHeight: 540)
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
            .task { await Updater.shared.check(automatic: true) }
            .onReceive(store.objectWillChange) { store.saveSoon() }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in store.persist() }
            .onDisappear { store.closeWindow(); Self.assigned.remove(windowID) }
    }
}

enum Sheet: String, Identifiable {
    case settings = "设置", project = "新建项目"
    var id: String { rawValue }
}

struct Studio: View {
    @EnvironmentObject var store: Workspace
    @LocalState private var sidebar = true
    @LocalState private var projectsOpen = true
    @LocalState private var inspectorTab: InspectorTab?
    @LocalState private var followReply = true
    @LocalState private var panel: Sheet?
    @LocalState private var rename: Chat?
    @LocalState private var monitor = false
    @LocalState private var trace: TraceFocus?
    @LocalState private var drafts = InspectorDrafts()
    @LocalState private var title = ""
    @LocalState private var deletion: Chat?

    @FocusState private var searchFocused: Bool
    @FocusState private var composerFocused: Bool

    var body: some View {
        GeometryReader { geometry in
            let layout = DesktopLayout(width: geometry.size.width, wantsSidebar: sidebar, inspecting: inspectorTab != nil)
            ZStack(alignment: .trailing) {
                workspace(layout)
                    .padding(.trailing, layout.reserved)
                    .disabled(layout.overlay)
                    .accessibilityHidden(layout.overlay)
                if layout.overlay {
                    Color.black.opacity(0.12)
                        .ignoresSafeArea()
                        .onTapGesture { inspectorTab = nil }
                }
                if inspectorTab != nil {
                    InspectorView(tab: $inspectorTab, trace: $trace, drafts: drafts)
                        .overlay(alignment: .leading) { Divider() }
                        .shadow(color: .black.opacity(layout.overlay ? 0.09 : 0), radius: 16, x: -4)
                        .transition(.move(edge: .trailing))
                }
            }
        }
        .foregroundStyle(Color.ink)
        .background(Color.paper.ignoresSafeArea())
        #if DOGO_PLUGIN_MONITOR
        .sheet(isPresented: $monitor) {
            if ClientFeatures.isVisible(.monitor) { RunMonitor() }
        }
        #endif
        .sheet(item: $panel) { item in
            Group {
                switch item {
                case .settings: SettingsCenter()
                case .project: NewProjectSheet()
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
        .alert("旧协作草稿将改为普通发送", isPresented: $store.legacySendConfirmation) {
            Button("取消", role: .cancel) { store.cancelLegacySend() }
            Button("改为普通发送") { Task { await store.confirmLegacySend() } }
        } message: {
            Text("草稿正文会保留。确认后只发送正文给正常接收助手，不再使用协作流程或助手覆盖。")
        }
        .onChange(of: store.active?.id) { _, _ in
            trace = nil
            followReply = true
            composerFocused = true
        }
        .onChange(of: store.sending) { _, sending in
            if !sending { composerFocused = true }
        }
        .task { await Task.yield(); composerFocused = true }
    }

    private func sidebarVisibility(_ layout: DesktopLayout) -> Binding<Bool> {
        Binding(get: { layout.showSidebar }, set: { visible in
            if visible && !layout.fitsBoth { inspectorTab = nil }
            sidebar = visible
        })
    }

    private func workspace(_ layout: DesktopLayout) -> some View {
        HStack(spacing: 0) {
            if layout.showSidebar {
                SidebarView(
                    sidebar: $sidebar,
                    projectsOpen: $projectsOpen,
                    panel: $panel,
                    focusSearch: { searchFocused = true },
                    focusComposer: { composerFocused = true },
                    searchFocused: $searchFocused,
                    onOpenMonitor: { monitor = true },
                    onOpenNotes: { _ in openInspector(.notes) },
                    onOpenTerminals: { _ in openInspector(.terminals) },
                    chatMenu: { chat in actions(chat) }
                )
                Rectangle().fill(Color.hairline).frame(width: 1).ignoresSafeArea()
            }

            VStack(spacing: 0) {
                ChatHeaderView(
                    sidebar: sidebarVisibility(layout),
                    compact: layout.chatWidth < 640,
                    inspectorTab: inspectorTab,
                    onToggleInspector: { toggleInspector($0) },
                    onFocusSearch: { Task { await Task.yield(); searchFocused = true } },
                    onSettings: { panel = .settings },
                    onMonitor: { monitor = true },
                    chatMenu: { chat in actions(chat) }
                )

                if store.active == nil {
                    Spacer(minLength: 24)
                    EmptyWelcomeView()
                    ComposerView(panel: $panel, composerFocused: $composerFocused, compact: layout.chatWidth < 740)
                        .padding(.horizontal, layout.chatWidth < 640 ? 16 : 28)
                    if store.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        SuggestionPillsView { composerFocused = true }
                            .padding(.horizontal, layout.chatWidth < 640 ? 16 : 28)
                    }
                    Spacer(minLength: 36)
                } else {
                    ChatTranscriptView(
                        followReply: $followReply,
                        onEditPrompt: { message in
                            store.draft = message.content
                            store.recipient = message.agent_id
                            store.inference = nil
                            store.useWorkflow = false
                            composerFocused = true
                        },
                        onOpenTrace: { runID in
                            if let chat = store.active { trace = TraceFocus(chat: chat.id, run: runID) }
                            openInspector(.trace)
                        }
                    )
                    if let chat = store.active, chat.archived == true {
                        HStack {
                            Text("会话已归档").foregroundStyle(Color.inkSecondary)
                            Button("恢复归档") {
                                Task { await store.change(chat, ["archived": false]) }
                            }
                        }
                        .padding(.bottom, 20)
                    } else {
                        ComposerView(panel: $panel, composerFocused: $composerFocused, compact: layout.chatWidth < 740)
                            .padding(.horizontal, layout.chatWidth < 640 ? 16 : 28)
                            .padding(.bottom, 20)
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private func toggleInspector(_ tab: InspectorTab) {
        guard InspectorView.allowed(tab, active: store.active != nil, project: store.project != nil) else { return }
        withAnimation(.easeOut(duration: 0.16)) {
            if inspectorTab == tab {
                inspectorTab = nil
            } else {
                if tab == .trace { trace = nil }
                inspectorTab = tab
            }
        }
    }

    private func openInspector(_ tab: InspectorTab) {
        guard InspectorView.allowed(tab, active: store.active != nil, project: store.project != nil) else { return }
        withAnimation(.easeOut(duration: 0.16)) {
            inspectorTab = tab
        }
    }

    private func showing(_ chat: Binding<Chat?>) -> Binding<Bool> {
        Binding(get: { chat.wrappedValue != nil }, set: { if !$0 { chat.wrappedValue = nil } })
    }

    private func exportMarkdown(_ chat: Chat) async {
        struct Export: Decodable { let markdown: String }
        let panel = NSSavePanel()
        panel.title = "导出 Markdown"
        let safe = chat.title.components(separatedBy: CharacterSet(charactersIn: "/:").union(.newlines)).joined(separator: "-")
        panel.nameFieldStringValue = String(safe.prefix(50)) + ".md"
        guard await panel.begin() == .OK, let url = panel.url else { return }
        do {
            let result: Export = try await store.api.read("conversations/\(chat.id)/markdown")
            try result.markdown.write(to: url, atomically: true, encoding: .utf8)
        } catch { store.report(error) }
    }

    @ViewBuilder private func actions(_ chat: Chat) -> some View {
        if store.active?.id == chat.id {
            Button("会话执行记录", systemImage: "clock.arrow.circlepath") {
                trace = nil
                openInspector(.trace)
            }
            if DesktopSchedule.available {
                Button("会话计划", systemImage: "calendar.badge.clock") {
                    openInspector(.schedule)
                }
            }
        }
        Button(chat.pinned == true ? "取消置顶" : "置顶") {
            Task { await store.change(chat, ["pinned": chat.pinned != true]) }
        }
        Menu("移入项目") {
            ForEach(store.projects.filter { $0.id != chat.project_id }) { folder in
                Button(folder.name) { Task { await store.change(chat, ["project_id": folder.id]) } }
            }
        }.disabled(!store.projects.contains { $0.id != chat.project_id } || store.sending)
        if chat.project_id != nil {
            Button("移出项目") {
                Task { await store.change(chat, ["project_id": NSNull()]) }
            }.disabled(store.sending)
        }
        Button(chat.archived == true ? "恢复归档" : "归档") {
            Task { await store.change(chat, ["archived": chat.archived != true]) }
        }.disabled(store.sending)
        Button("导出 Markdown…") { Task { await exportMarkdown(chat) } }
        Button("重命名") { title = chat.title; rename = chat }
        Menu("交接给") {
            ForEach(store.agents.filter { $0.id != chat.default_agent_id }) { choice in
                Button(choice.displayName(in: store.models)) {
                    Task { await store.change(chat, ["default_agent_id": choice.id]) }
                }
            }
        }.disabled(store.agents.count < 2)
        Divider()
        Button("删除会话", role: .destructive) { deletion = chat }
    }
}

// 使用属性包装器，兼容仅安装 Command Line Tools 的 SDK。
typealias LocalState<Value> = SwiftUI.State<Value>

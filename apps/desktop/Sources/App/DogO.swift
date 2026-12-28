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
        #if DOGO_COMPANION_PREVIEW
        Window("DogO · 小柚", id: "workspace") {
            CompanionPreview { StudioWindow() }
        }
        .defaultSize(width: 1280, height: 800)
        .windowStyle(.hiddenTitleBar)
        #elseif DOGO_ROOM_PREVIEW
        Window("DogO · 本机体验", id: "workspace") {
            if ProcessInfo.processInfo.environment["DOGO_ROOM_PREVIEW"] == "1" {
                StudioWindow()
            } else {
                Text("请通过「协作室.command」打开体验版。").padding(32)
            }
        }
        .defaultSize(width: 1180, height: 780)
        .windowStyle(.hiddenTitleBar)
        #else
        WindowGroup("DogO", id: "workspace") {
            StudioWindow()
        }
        .defaultSize(width: 1180, height: 780)
        .windowStyle(.hiddenTitleBar)
        .commands { StudioCommands(); UpdateCommands() }
        #endif
    }
}

private struct StudioCommands: Commands {
    @FocusedObject var active: Workspace?
    @Environment(\.openWindow) private var openWindow
    var body: some Commands {
        CommandGroup(replacing: .newItem) {
            Button("新建会话") { if let active { active.newChat() } else { openWindow(id: "workspace") } }
                .keyboardShortcut("n")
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
        Studio()
            #if DOGO_COLLABORATION
            .modifier(ConversationRoomHost(store: store))
            #endif
            #if DOGO_COMPANION_PREVIEW
            .modifier(CompanionHost(store: store))
            #endif
            .environmentObject(store).focusedSceneObject(store)
            .frame(minWidth: 820, minHeight: 540)
            .tint(.clay)
            .task {
                if windowID.isEmpty || Self.assigned.contains(windowID) {
                    windowID = Self.assigned.contains("main") ? UUID().uuidString : "main"
                }
                Self.assigned.insert(windowID)
                store.enableRestore(windowID)
                await store.connect()
                await store.maintainConnection()
            }
            #if !DOGO_ROOM_PREVIEW && !DOGO_COMPANION_PREVIEW
            .task { await Updater.shared.check(automatic: true) }
            #endif
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in store.persist() }
            .onDisappear { store.closeWindow(); Self.assigned.remove(windowID) }
    }
}

enum Sheet: Identifiable {
    case center(SettingsPage, Int?)
    case assistantTools(Int)
    case project
    #if DOGO_BRANCHES
    case branches(Chat)
    case conclusion(Chat)
    #endif

    var id: String {
        switch self {
        case .center(let page, let projectID):
            "settings-\(page.rawValue)-\(projectID.map(String.init) ?? "none")"
        case .assistantTools(let id): "assistant-tools-\(id)"
        case .project:
            "project"
        #if DOGO_BRANCHES
        case .branches(let chat):
            "branches-\(chat.id)"
        case .conclusion(let chat):
            "conclusion-\(chat.id)"
        #endif
        }
    }

    static var settings: Sheet { .center(.agents, nil) }
    static var permissions: Sheet { .center(.permissions, nil) }
    static func projectSettings(_ id: Int) -> Sheet { .center(.projects, id) }
}

struct Studio: View {
    @EnvironmentObject var store: Workspace
    @LocalState private var sidebar = true
    @LocalState private var inspectorTab: InspectorTab?
    @LocalState private var panel: Sheet?
    @LocalState private var rename: Chat?
    @LocalState private var trace: TraceFocus?
    @LocalState private var title = ""
    @LocalState private var deletion: Chat?
    @LocalState private var resizingSidebar = false
    @LocalState private var sidebarWidth: CGFloat = DesktopLayout.storedWidth(
        key: "DogO.layout.sidebarWidth",
        fallback: DesktopLayout.sidebar,
        limits: DesktopLayout.sidebarLimits
    )
    @LocalState private var inspectorWidth: CGFloat = DesktopLayout.storedWidth(
        key: "DogO.layout.inspectorWidth",
        fallback: DesktopLayout.inspector,
        limits: DesktopLayout.inspectorLimits
    )

    @FocusState private var searchFocused: Bool
    @FocusState private var composerFocused: Bool
    private var splitActive: Bool {
        #if DOGO_BRANCHES
        store.side != nil
        #else
        false
        #endif
    }

    var body: some View {
        GeometryReader { geometry in
            let layout = DesktopLayout(
                width: geometry.size.width,
                wantsSidebar: sidebar,
                inspecting: inspectorTab != nil,
                split: splitActive,
                sidebarWidth: sidebarWidth,
                inspectorWidth: inspectorWidth,
                keepDocked: resizingSidebar
            )
            ZStack(alignment: .trailing) {
                workspace(layout, in: geometry.size.width)
                    .padding(.trailing, layout.reserved)
                    .disabled(layout.overlay)
                    .accessibilityHidden(layout.overlay)
                if layout.overlay {
                    Color.black.opacity(0.12)
                        .ignoresSafeArea()
                        .onTapGesture { inspectorTab = nil }
                }
                if inspectorTab != nil {
                    InspectorView(tab: $inspectorTab, trace: $trace, width: layout.inspectorWidth)
                        .shadow(color: .black.opacity(layout.overlay ? 0.09 : 0), radius: 16, x: -4)
                        .overlay(alignment: .leading) {
                            inspectorResizeHandle(in: geometry.size.width, layout: layout)
                        }
                        .transition(.move(edge: .trailing))
                }
            }
            .motion(.panel, value: layout.showSidebar)
            .motion(.panel, value: layout.inspecting)
            .onChange(of: layout.overlay) { _, _ in NSCursor.arrow.set() }
        }
        .foregroundStyle(Color.ink)
        .background(Color.paper.ignoresSafeArea())
        .overlayPreferenceValue(InferenceAnchor.self) { anchor in
            if let anchor { InferenceOverlay(anchor: anchor) }
        }
        .sheet(item: $panel) { item in
            Group {
                switch item {
                case .center(let page, let projectID):
                    SettingsCenter(initialPage: page, initialProjectID: projectID)
                        .id(item.id)
                case .assistantTools(let id):
                    SettingsCenter(toolsFor: id).id(item.id)
                case .project:
                    NewProjectSheet()
                #if DOGO_BRANCHES
                case .branches(let chat):
                    BranchTree(chat: chat)
                case .conclusion(let chat):
                    ConclusionSheet(chat: chat)
                #endif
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
            composerFocused = true
        }
        .onChange(of: store.sending) { _, sending in
            if !sending { composerFocused = true }
        }
        .task { await Task.yield(); composerFocused = true }
    }

    private func sidebarVisibility(_ layout: DesktopLayout) -> Binding<Bool> {
        Binding(get: { layout.showSidebar }, set: { visible in
            #if DOGO_BRANCHES
            if visible && !layout.canShowSidebar {
                guard store.side?.sending != true else { store.issue = "请等待右栏提交完成"; return }
                store.closeSide()
            }
            #endif
            sidebar = visible
        })
    }

    private func workspace(_ layout: DesktopLayout, in totalWidth: CGFloat) -> some View {
        HStack(spacing: 0) {
            if layout.showSidebar {
                SidebarView(
                    sidebar: $sidebar,
                    panel: $panel,
                    focusComposer: { composerFocused = true },
                    searchFocused: $searchFocused,
                    width: layout.sidebarWidth,
                    chatMenu: { chat in actions(chat) }
                )
                .environmentObject(store.expansion)
                .overlay(alignment: .trailing) {
                    sidebarResizeHandle(in: totalWidth, layout: layout)
                }
                .transition(.move(edge: .leading))
            }

            VStack(spacing: 0) {
                ChatHeaderView(
                    sidebar: sidebarVisibility(layout),
                    compact: splitActive || layout.chatWidth < 640,
                    inspectorTab: inspectorTab,
                    onToggleInspector: { toggleInspector($0) },
                    onFocusSearch: { Task { await Task.yield(); searchFocused = true } },
                    onSettings: { panel = .settings },
                    chatMenu: { chat in actions(chat) }
                )

                if store.active == nil {
                    Spacer(minLength: 24)
                    EmptyWelcomeView()
                    ComposerView(input: store.input, panel: $panel, composerFocused: $composerFocused, compact: splitActive || layout.chatWidth < 740)
                        .padding(.horizontal, layout.chatWidth < 640 ? 16 : 28)
                    if store.selectedSpace != nil && store.draftEmpty {
                        SuggestionPillsView { composerFocused = true }
                            .padding(.horizontal, layout.chatWidth < 640 ? 16 : 28)
                    }
                    Spacer(minLength: 36)
                } else {
                    ChatTranscriptView(
                        onEditPrompt: { message in
                            Task {
                                await store.editPrompt(message)
                                composerFocused = true
                            }
                        },
                        onOpenTrace: { runID in
                            if let chat = store.active { trace = TraceFocus(chat: chat.id, run: runID) }
                            openInspector(.trace)
                        },
                        onOpenDelegates: { openInspector(.delegates) }
                    )
                    .id(store.active?.id)
                    if let chat = store.active, chat.archived == true {
                        HStack {
                            Text("会话已归档").foregroundStyle(Color.inkSecondary)
                            Button("恢复归档") {
                                Task { await store.change(chat, ["archived": false]) }
                            }
                        }
                        .padding(.bottom, 20)
                    } else {
                        ComposerView(input: store.input, panel: $panel, composerFocused: $composerFocused, compact: splitActive || layout.chatWidth < 740)
                            .padding(.horizontal, layout.chatWidth < 640 ? 16 : 28)
                            .padding(.bottom, 20)
                    }
                }
            }
            // 面板只移动外框。正文直接采用目标宽度，避免动画中逐帧换行。
            .transaction(value: layout.chatWidth) { $0.animation = nil }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            #if DOGO_BRANCHES
            if let peer = store.side {
                Divider()
                BranchPane(peer: peer, panel: $panel) { run in
                    if let chat = peer.active { trace = TraceFocus(chat: chat.id, run: run) }
                    openInspector(.trace)
                }
                .id(ObjectIdentifier(peer))
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            #endif
        }
    }

    private func sidebarResizeHandle(in totalWidth: CGFloat, layout: DesktopLayout) -> some View {
        let reserved = layout.inspecting && !layout.overlay ? layout.inspectorWidth + 1 : 0
        let maximum = splitActive ? totalWidth - reserved - DesktopLayout.minimumSplit - 1 :
            DesktopLayout.sidebarMaximum(windowWidth: totalWidth, reservedInspector: reserved)
        return PanelResizeHandle(
            width: layout.sidebarWidth,
            minimum: DesktopLayout.minimumSidebarWidth,
            maximum: maximum,
            collapseBelow: DesktopLayout.sidebarCollapseThreshold,
            direction: 1,
            label: "调整左侧栏宽度",
            onChange: { value in
                resizingSidebar = true
                sidebarWidth = value
            },
            onCommit: { value in
                resizingSidebar = false
                sidebarWidth = value
                DesktopLayout.saveWidth(value, key: "DogO.layout.sidebarWidth")
            },
            onCollapse: {
                resizingSidebar = false
                sidebar = false
            },
            onReset: {
                resizingSidebar = false
                sidebarWidth = DesktopLayout.sidebar
                DesktopLayout.saveWidth(DesktopLayout.sidebar, key: "DogO.layout.sidebarWidth")
            }
        )
    }

    private func inspectorResizeHandle(in totalWidth: CGFloat, layout: DesktopLayout) -> some View {
        let maximum = DesktopLayout.inspectorMaximum(windowWidth: totalWidth)
        return PanelResizeHandle(
            width: layout.inspectorWidth,
            minimum: DesktopLayout.minimumInspectorWidth,
            maximum: maximum,
            collapseBelow: DesktopLayout.inspectorCollapseThreshold,
            direction: -1,
            label: "调整右侧检查器宽度",
            onChange: { inspectorWidth = $0 },
            onCommit: { value in
                inspectorWidth = value
                DesktopLayout.saveWidth(value, key: "DogO.layout.inspectorWidth")
            },
            onCollapse: {
                inspectorTab = nil
            },
            onReset: {
                inspectorWidth = DesktopLayout.inspector
                DesktopLayout.saveWidth(DesktopLayout.inspector, key: "DogO.layout.inspectorWidth")
            }
        )
    }

    private func toggleInspector(_ tab: InspectorTab) {
        guard InspectorView.allowed(tab, active: store.active != nil, project: store.project != nil) else { return }
        if inspectorTab == tab {
            inspectorTab = nil
        } else {
            if tab == .trace { trace = nil }
            inspectorTab = tab
        }
    }

    private func openInspector(_ tab: InspectorTab) {
        guard InspectorView.allowed(tab, active: store.active != nil, project: store.project != nil) else { return }
        inspectorTab = tab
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
        #if DOGO_BRANCHES
        if chat.branch_group != nil {
            Button("查看对话树…", systemImage: "arrow.triangle.branch") {
                panel = .branches(chat)
            }
            if chat.id == store.active?.id && chat.branch_parent_id != nil {
                Button("回到分叉点", systemImage: "arrow.turn.up.left") {
                    Task {
                        do { try await store.returnToParent(chat) } catch { store.report(error) }
                    }
                }
                Button("带回结论…", systemImage: "text.badge.plus") { panel = .conclusion(chat) }
            }
            if chat.id == store.side?.active?.id {
                Button("结束并排") { store.closeSide() }.disabled(store.side?.sending == true)
            } else if let active = store.active, active.id != chat.id, chat.belongsToTree(of: active) {
                Button("并排打开", systemImage: "rectangle.split.2x1") {
                    do { try store.openSide(chat) } catch { store.report(error) }
                }
            }
            Divider()
        }
        #endif
        if store.active?.id == chat.id {
            Button("会话执行记录", systemImage: "clock.arrow.circlepath") {
                trace = nil
                openInspector(.trace)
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

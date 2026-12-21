import SwiftUI

struct SidebarView<ChatMenu: View>: View {
    @EnvironmentObject var store: Workspace
    @Binding var sidebar: Bool
    @Binding var projectsOpen: Bool
    @Binding var panel: Sheet?
    var focusSearch: () -> Void
    var focusComposer: () -> Void
    var searchFocused: FocusState<Bool>.Binding
    var onOpenMonitor: () -> Void
    var onOpenNotes: (Int) -> Void
    var onOpenTerminals: (Int?) -> Void
    @ViewBuilder var chatMenu: (Chat) -> ChatMenu

    @LocalState private var renamingProject: Project?
    @LocalState private var deletingProject: Project?
    @LocalState private var projectName = ""
    @LocalState private var priorityProject: Project?
    @LocalState private var hoveredProject: Int?
    @LocalState private var hoveredChat: Int?

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            brandHeader
            newChatButton
            searchField
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    workspaceSection
                    Divider().overlay(Color.hairline).padding(.horizontal, 8).padding(.vertical, 8)
                    conversationsSection
                }
                .padding(.bottom, 10)
            }
            bottomDock
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 10)
        .frame(width: DesktopLayout.sidebar)
        .background(Color.rail.ignoresSafeArea())
        .alert("重命名项目", isPresented: presenting($renamingProject), presenting: renamingProject) { folder in
            TextField("项目名称", text: $projectName)
            Button("取消", role: .cancel) {}
            Button("保存") {
                let name = projectName
                Task { await store.renameProject(folder.id, to: name) }
            }.disabled(projectName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .alert("删除项目？", isPresented: presenting($deletingProject), presenting: deletingProject) { folder in
            Button("取消", role: .cancel) {}
            Button("删除项目", role: .destructive) {
                Task { await store.deleteProject(folder.id) }
            }
        } message: { folder in
            Text("“\(folder.name)”中的会话会移到普通会话，项目文件会保留。项目设置将被删除，旧任务不能再恢复或写回。")
        }
        .popover(item: $priorityProject) { project in
            ProjectPriority(api: store.api, project: project)
        }
    }

    private var brandHeader: some View {
        HStack(spacing: 8) {
            Mark(size: 22)
            Text("DogO").font(.system(size: 18, weight: .semibold, design: .rounded))
            Spacer()
            Button { withAnimation(.easeOut(duration: 0.16)) { sidebar = false } } label: {
                Image(systemName: "sidebar.left")
            }
            .buttonStyle(ToolbarIconStyle())
            .help("收起侧栏")
            .accessibilityLabel("收起侧栏")
        }
        .padding(.horizontal, 6)
        .padding(.top, 12)
        .padding(.bottom, 6)
    }

    private var newChatButton: some View {
        Button {
            store.newChat()
            focusComposer()
        } label: {
            HStack(spacing: 8) {
                Image(systemName: "square.and.pencil")
                Text(store.project == nil ? "新建会话" : "新建项目会话")
                    .fontWeight(.medium)
                Spacer()
                Text("⌘N")
                    .font(.caption2.monospaced())
                    .foregroundStyle(Color.clay.opacity(0.75))
            }
            .padding(.horizontal, 11)
            .frame(height: 36)
            .foregroundStyle(Color.clay)
            .background(Color.claySoft, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).stroke(Color.clayBorder.opacity(0.6), lineWidth: 1))
        }
        .buttonStyle(.plain)
    }

    private var searchField: some View {
        HStack(spacing: 7) {
            Image(systemName: "magnifyingglass")
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)
            TextField(store.project == nil ? "搜索普通会话" : "搜索项目会话", text: $store.search)
                .textFieldStyle(.plain)
                .font(.callout)
                .focused(searchFocused)
            if !store.search.isEmpty {
                Button { store.search = "" } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("清空搜索")
            } else {
                Text("⌘F")
                    .font(.caption2.monospaced())
                    .foregroundStyle(.tertiary)
            }
        }
        .padding(.horizontal, 10)
        .frame(height: 32)
        .background(Color.surface.opacity(0.78), in: RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color.hairline, lineWidth: 1))
        .padding(.bottom, 4)
    }

    @ViewBuilder private var workspaceSection: some View {
        let ordinaryTasks = store.tasks.filter { $0.chat.project_id == nil }
        Button {
            store.openScope(nil)
            focusComposer()
        } label: {
            HStack(spacing: 8) {
                Image(systemName: store.project == nil ? "bubble.left.and.bubble.right.fill" : "bubble.left.and.bubble.right")
                    .foregroundStyle(store.project == nil ? Color.clay : Color.inkSecondary)
                Text("普通会话")
                    .fontWeight(store.project == nil ? .semibold : .regular)
                Spacer()
                taskIndicator(for: ordinaryTasks)
            }
        }
        .buttonStyle(RailButton(selected: store.project == nil, accent: true, compact: true))
        .help("所有助手未关联项目的对话")

        HStack(spacing: 6) {
            Button {
                withAnimation(.easeOut(duration: 0.15)) { projectsOpen.toggle() }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: projectsOpen ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9.5, weight: .bold))
                        .frame(width: 10)
                    Text("项目")
                }
            }
            .buttonStyle(.plain)
            Spacer()
            Button { panel = .project } label: {
                Image(systemName: "plus")
                    .font(.caption.weight(.semibold))
                    .frame(width: 22, height: 22)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help("新建项目")
            .accessibilityLabel("新建项目")
            .disabled(!store.online || store.sending)
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(Color.inkSecondary)
        .padding(.horizontal, 10)
        .padding(.top, 8)
        .padding(.bottom, 2)

        if projectsOpen {
            ForEach(store.projects) { folder in
                projectRow(folder)
            }
            if store.projects.isEmpty {
                Button { panel = .project } label: {
                    Label("添加工作目录", systemImage: "folder.badge.plus")
                        .font(.callout)
                        .foregroundStyle(Color.inkSecondary)
                }
                .buttonStyle(RailButton(compact: true))
                .disabled(!store.online || store.sending)
            }
        }
    }

    private func presenting(_ project: Binding<Project?>) -> Binding<Bool> {
        Binding(get: { project.wrappedValue != nil }, set: { if !$0 { project.wrappedValue = nil } })
    }

    private func projectRow(_ folder: Project) -> some View {
        let active = store.project == folder.id
        let folderTasks = store.tasks.filter { $0.chat.project_id == folder.id }
        return HStack(spacing: 4) {
            Button {
                store.openScope(folder.id)
                focusComposer()
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: active ? "folder.fill" : "folder")
                        .foregroundStyle(active ? Color.clay : Color.inkSecondary)
                    Text(folder.name)
                        .fontWeight(active ? .semibold : .regular)
                        .lineLimit(1)
                    Spacer()
                    taskIndicator(for: folderTasks)
                }
            }
            .buttonStyle(RailButton(selected: active, accent: true, compact: true))
            .help(folder.workspace_root ?? folder.name)
            .contextMenu {
                Button("新建项目会话", systemImage: "square.and.pencil") {
                    store.select(nil, project: folder.id)
                    focusComposer()
                }
                Button("重命名项目…", systemImage: "pencil") {
                    projectName = folder.name
                    renamingProject = folder
                }
                Button("修改默认工作目录…", systemImage: "folder.badge.gearshape") {
                    let picker = NSOpenPanel()
                    picker.canChooseDirectories = true
                    picker.canChooseFiles = false
                    picker.prompt = "设为默认目录"
                    picker.message = "原目录仍可选择。已为当前草稿选择的目录不变。"
                    if let root = folder.workspace_root { picker.directoryURL = URL(fileURLWithPath: root) }
                    guard picker.runModal() == .OK, let url = picker.url else { return }
                    Task { await store.setDefaultWorkspace(folder.id, root: url.path) }
                }
                if ClientFeatures.isVisible(.memory) {
                    Button("项目笔记", systemImage: "book") {
                        if store.project != folder.id { store.select(nil, project: folder.id) }
                        onOpenNotes(folder.id)
                    }
                }
                if DesktopTerminal.available {
                    Button("终端与后台服务", systemImage: "terminal") {
                        if store.project != folder.id { store.select(nil, project: folder.id) }
                        onOpenTerminals(folder.id)
                    }
                }
                if ClientFeatures.projectPriorityVisible {
                    Button("排队优先级", systemImage: "arrow.up.arrow.down") {
                        priorityProject = folder
                    }
                }
                Divider()
                Button("删除项目…", systemImage: "trash", role: .destructive) {
                    deletingProject = folder
                }
            }

            if ClientFeatures.projectPriorityVisible {
                Button {
                    priorityProject = folder
                } label: {
                    Image(systemName: "arrow.up.arrow.down")
                        .font(.caption2)
                        .foregroundStyle(Color.inkSecondary)
                        .frame(width: 22, height: 24)
                }
                .buttonStyle(.plain)
                .help("项目排队优先级")
                .accessibilityLabel("项目排队优先级")
                .opacity(active || hoveredProject == folder.id ? 1 : 0)
            }
        }
        .onHover { hoveredProject = $0 ? folder.id : (hoveredProject == folder.id ? nil : hoveredProject) }
    }

    @ViewBuilder private func taskIndicator(for tasks: [LiveTask]) -> some View {
        if !tasks.isEmpty {
            let needsAttention = tasks.contains { $0.pending || $0.question == true }
            Circle()
                .fill(needsAttention ? Color.statusWarning : Color.clay)
                .frame(width: 6, height: 6)
        }
    }

    @ViewBuilder private var conversationsSection: some View {
        let running = store.tasks.filter { $0.chat.project_id == store.project }
        let matches = conversationRows(running)
        HStack {
            Text(store.showingArchive ? "已归档" : (store.folder.map { $0.name + " · 会话" } ?? "普通会话 · 历史"))
                .lineLimit(1)
            Button { store.toggleArchive() } label: {
                Image(systemName: store.showingArchive ? "arrow.uturn.backward" : "archivebox")
            }
            .buttonStyle(.plain)
            .help(store.showingArchive ? "返回会话列表" : "查看已归档会话")
            .accessibilityLabel(store.showingArchive ? "返回会话列表" : "查看已归档会话")
            Spacer()
            Text("\(matches.count)")
                .monospacedDigit()
                .padding(.horizontal, 6)
                .padding(.vertical, 1)
                .background(Color.mist, in: Capsule())
        }
        .font(.caption.weight(.semibold))
        .foregroundStyle(Color.inkSecondary)
        .padding(.horizontal, 10)
        .padding(.bottom, 4)

        ForEach(matches) { chat in
            let selected = store.active?.id == chat.id
            let task = running.first { $0.chat.id == chat.id }
            HStack(spacing: 4) {
                Button { store.select(chat) } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 4) {
                            if chat.pinned == true {
                                Image(systemName: "pin.fill").font(.caption2).foregroundStyle(Color.clay)
                            }
                            Text(chat.title)
                                .fontWeight(selected ? .medium : .regular)
                                .lineLimit(1)
                        }
                        if let task {
                            HStack(spacing: 5) {
                                Circle()
                                    .fill(task.pending || task.question == true ? Color.statusWarning : Color.clay)
                                    .frame(width: 5, height: 5)
                                Text(store.activityLabel(task))
                                    .lineLimit(1)
                            }
                            .font(.caption2)
                            .foregroundStyle(task.pending || task.question == true ? Color.statusWarning : Color.clay)
                        }
                    }
                }
                .buttonStyle(RailButton(selected: selected))
                .contextMenu { chatMenu(chat) }

                Menu {
                    chatMenu(chat)
                } label: {
                    Image(systemName: "ellipsis")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                        .frame(width: 22, height: 26)
                        .contentShape(Rectangle())
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .tint(.inkSecondary)
                .help("会话操作")
                .accessibilityLabel("会话操作")
                .opacity(selected || hoveredChat == chat.id ? 1 : 0)
            }
            .onHover { hoveredChat = $0 ? chat.id : (hoveredChat == chat.id ? nil : hoveredChat) }
        }

        if matches.isEmpty {
            Text(store.search.isEmpty ? "暂无会话" : "没有匹配的会话")
                .foregroundStyle(Color.inkSecondary)
                .font(.callout)
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
        }
    }

    private func conversationRows(_ running: [LiveTask]) -> [Chat] {
        guard store.search.isEmpty, !store.showingArchive else { return store.chats }
        let pinned = store.chats.filter { $0.pinned == true }
        var seen = Set<Int>()
        var groups = Set<String>()
        return (pinned + running.map(\.chat) + store.chats).compactMap { chat in
            guard seen.insert(chat.id).inserted else { return nil }
            guard let group = chat.branch_group else { return chat }
            guard groups.insert(group).inserted else { return nil }
            return store.active?.branch_group == group ? store.active : chat
        }
    }

    private var bottomDock: some View {
        VStack(alignment: .leading, spacing: 3) {
            Divider().overlay(Color.hairline).padding(.bottom, 4)
            #if DOGO_PLUGIN_MONITOR
            if ClientFeatures.isVisible(.monitor) {
                MonitorButton(tasks: store.tasks, onOpenMonitor: onOpenMonitor)
            }
            #endif

            Button { panel = .settings } label: {
                HStack(spacing: 9) {
                    Image(systemName: "gearshape")
                        .frame(width: 18)
                    Text("设置").font(.callout.weight(.medium))
                    Spacer()
                    Text("⌘,").font(.caption2.monospaced()).foregroundStyle(.tertiary)
                }
            }
            .buttonStyle(RailButton(compact: true))
            .keyboardShortcut(",")

            Button { Task { await store.connect() } } label: {
                HStack(spacing: 8) {
                    Circle()
                        .fill(store.online ? Color.statusSuccess : Color.statusWarning)
                        .frame(width: 7, height: 7)
                    Text(store.connecting ? "正在连接…" : store.online ? "Rust 服务已连接" : "本地服务未连接")
                        .font(.caption)
                    Spacer()
                    Image(systemName: "arrow.clockwise").font(.caption2)
                }
                .foregroundStyle(Color.inkSecondary)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
            }
            .buttonStyle(.plain)
            .disabled(store.connecting || store.sending)
            .help("重新连接服务")
        }
    }
}

import SwiftUI

struct SidebarView<ChatMenu: View>: View {
    @EnvironmentObject var store: Workspace
    @Binding var sidebar: Bool
    @Binding var panel: Sheet?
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
                LazyVStack(alignment: .leading, spacing: 3) {
                    projectTree
                    ordinarySection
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
            Button { Task { await store.connect() } } label: {
                Circle()
                    .fill(store.online ? Color.statusSuccess : Color.statusWarning)
                    .frame(width: 7, height: 7)
                    .padding(5).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(store.connecting || store.sending)
            .help(store.connecting ? "正在连接…" : store.online ? "本地服务已连接，点击重新连接" : "本地服务未连接，点击重试")
            .accessibilityLabel("重新连接服务")
            Spacer()
            Button { store.toggleArchive() } label: {
                Image(systemName: store.showingArchive ? "arrow.uturn.backward" : "archivebox")
            }
            .buttonStyle(ToolbarIconStyle(active: store.showingArchive))
            .help(store.showingArchive ? "返回会话列表" : "查看已归档会话")
            .accessibilityLabel(store.showingArchive ? "返回会话列表" : "查看已归档会话")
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
                Image(systemName: "plus")
                Text("新会话")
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
            TextField(store.showingArchive ? "搜索已归档会话" : "搜索会话", text: $store.search)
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

    private var filtering: Bool { !store.search.isEmpty || store.showingArchive }

    @ViewBuilder private var projectTree: some View {
        HStack {
            Text(store.showingArchive ? "已归档 · 项目" : "项目")
            Spacer()
            if !store.showingArchive {
                Button { panel = .project } label: { Image(systemName: "plus") }
                    .help("新建项目").accessibilityLabel("新建项目")
                    .disabled(!store.online || store.sending)
            }
        }
        .buttonStyle(.plain)
        .font(.callout.weight(.semibold))
        .padding(.horizontal, 10)
        .padding(.vertical, 6)

        ForEach(store.projects) { folder in
            let matches = store.sidebarChats[folder.id]?.isEmpty == false
            if !filtering || matches {
                let expanded = filtering || store.expandedProjects.contains(folder.id)
                projectRow(folder, expanded: expanded)
                if expanded {
                    conversations(in: folder.id)
                        .padding(.leading, 42)
                }
            }
        }
        if store.projects.isEmpty && !filtering {
            Button { panel = .project } label: {
                Label("新建项目", systemImage: "folder.badge.plus")
                    .font(.callout).foregroundStyle(Color.inkSecondary)
            }
            .buttonStyle(RailButton(compact: true))
            .disabled(!store.online || store.sending)
        } else if filtering && !store.sidebarChats.keys.contains(where: { $0 != nil }) {
            emptyLabel.padding(.leading, 16)
        }
    }

    private var ordinarySection: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack {
                Button {
                    store.openScope(nil)
                    focusComposer()
                } label: {
                    HStack {
                        Text(store.showingArchive ? "已归档 · 普通会话" : "普通会话")
                        taskIndicator(for: store.tasks.filter { $0.chat.project_id == nil })
                    }
                }
                .help("所有助手未关联项目的对话")
                Spacer()
                if !store.showingArchive {
                    Button {
                        if store.project == nil { store.newChat() } else { store.select(nil) }
                        focusComposer()
                    } label: { Image(systemName: "plus") }
                    .help("新建普通会话").accessibilityLabel("新建普通会话")
                }
            }
            .font(.callout.weight(.semibold))
            .buttonStyle(.plain)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            conversations(in: nil).padding(.leading, 16)
        }
        .padding(.top, 12)
    }

    private func presenting(_ project: Binding<Project?>) -> Binding<Bool> {
        Binding(get: { project.wrappedValue != nil }, set: { if !$0 { project.wrappedValue = nil } })
    }

    private func projectRow(_ folder: Project, expanded: Bool) -> some View {
        let active = store.project == folder.id
        let folderTasks = store.tasks.filter { $0.chat.project_id == folder.id }
        return HStack(spacing: 0) {
            Button {
                withAnimation(.easeOut(duration: 0.14)) {
                    if expanded { store.expandedProjects.remove(folder.id) }
                    else { store.expandedProjects.insert(folder.id) }
                }
            } label: {
                Image(systemName: expanded ? "chevron.down" : "chevron.right")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(Color.inkSecondary)
                    .frame(width: 24, height: 28)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(filtering)
            .accessibilityLabel((expanded ? "收起项目 " : "展开项目 ") + folder.name)
            Button {
                store.openScope(folder.id)
                focusComposer()
            } label: {
                HStack(spacing: 6) {
                    Text(folder.name)
                        .fontWeight(active ? .semibold : .regular)
                        .lineLimit(1)
                    Spacer()
                    taskIndicator(for: folderTasks)
                }
            }
            .buttonStyle(RailButton(selected: active && store.active == nil, accent: true, compact: true))
            .help(folder.workspace_root ?? folder.name)
            .contextMenu {
                Button("新建项目会话", systemImage: "square.and.pencil") {
                    if active { store.newChat() } else { store.select(nil, project: folder.id) }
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

            if !filtering {
                Button {
                    if active { store.newChat() } else { store.select(nil, project: folder.id) }
                    focusComposer()
                } label: {
                    Image(systemName: "plus")
                        .font(.caption)
                        .frame(width: 22, height: 24)
                }
                .buttonStyle(.plain)
                .help("新建项目会话")
                .accessibilityLabel("在 " + folder.name + " 新建会话")
                .opacity(hoveredProject == folder.id ? 1 : 0)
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

    private var emptyLabel: some View {
        Text(store.search.isEmpty ? "暂无会话" : "没有匹配的会话")
            .foregroundStyle(Color.inkSecondary)
            .font(.caption)
            .padding(.horizontal, 10)
            .padding(.vertical, 5)
    }

    @ViewBuilder private func conversations(in folder: Int?) -> some View {
        let running = store.tasks.filter { $0.chat.project_id == folder }
        let matches = store.sidebarRows(in: folder, running: running)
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
                .buttonStyle(RailButton(selected: selected, compact: true))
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

        if matches.isEmpty { emptyLabel }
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
        }
    }
}

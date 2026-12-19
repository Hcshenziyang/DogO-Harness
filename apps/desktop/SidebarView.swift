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
            .disabled(store.sending)
            bottomDock
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 10)
        .frame(width: DesktopLayout.sidebar)
        .background(Color.rail.ignoresSafeArea())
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
            store.select(nil, project: store.project)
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
        .disabled(store.sending)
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
            store.select(nil)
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
        .help("默认助手名下未关联项目的对话")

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

    private func projectRow(_ folder: Project) -> some View {
        let active = store.project == folder.id
        let folderTasks = store.tasks.filter { $0.chat.project_id == folder.id }
        return HStack(spacing: 4) {
            Button {
                store.select(nil, project: folder.id)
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
                if ClientFeatures.isVisible(.memory) {
                    Button("项目笔记", systemImage: "book") {
                        if store.project != folder.id { store.select(nil, project: folder.id) }
                        onOpenNotes(folder.id)
                    }
                }
                if ClientFeatures.isVisible(.terminal) {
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
            Text(store.folder.map { $0.name + " · 会话" } ?? "普通会话 · 历史")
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
                        Text(chat.title)
                            .fontWeight(selected ? .medium : .regular)
                            .lineLimit(1)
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
        guard store.search.isEmpty else { return store.chats }
        var seen = Set<Int>()
        return (running.map(\.chat) + store.chats).filter { seen.insert($0.id).inserted }
    }

    private var bottomDock: some View {
        VStack(alignment: .leading, spacing: 3) {
            Divider().overlay(Color.hairline).padding(.bottom, 4)
            if ClientFeatures.isVisible(.monitor) {
                Button(action: onOpenMonitor) {
                    HStack(spacing: 9) {
                        Image(systemName: "waveform.path.ecg")
                            .frame(width: 18)
                        Text("运行监视").font(.callout.weight(.medium))
                        Spacer()
                        if !store.tasks.isEmpty {
                            let attention = store.tasks.contains { $0.pending || $0.question == true }
                            Text(store.tasks.count.formatted())
                                .font(.caption2.weight(.semibold).monospacedDigit())
                                .foregroundStyle(.white)
                                .padding(.horizontal, 7)
                                .padding(.vertical, 2)
                                .background(attention ? Color.statusWarning : Color.clay, in: Capsule())
                        } else {
                            Text("⌘J").font(.caption2.monospaced()).foregroundStyle(.tertiary)
                        }
                    }
                }
                .buttonStyle(RailButton(compact: true))
                .keyboardShortcut("j")
                .accessibilityLabel("运行监视")
            }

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
            .disabled(store.sending)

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

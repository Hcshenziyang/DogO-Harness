import SwiftUI
import AppKit

private enum SidebarScope {
    case all, project
}

struct SidebarView<ChatMenu: View>: View {
    @EnvironmentObject var store: Workspace
    // 展开状态单独观察，折叠项目不会让会话记录等其它界面重绘。
    @EnvironmentObject private var expansion: ProjectExpansion
    @Binding var sidebar: Bool
    @Binding var panel: Sheet?
    var focusComposer: () -> Void
    var searchFocused: FocusState<Bool>.Binding
    var width: CGFloat = DesktopLayout.sidebar
    @ViewBuilder var chatMenu: (Chat) -> ChatMenu

    @LocalState private var deletingProject: Project?
    @Namespace private var selection
    @LocalState private var scope: SidebarScope = .all

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            brandHeader
            newChatButton
            if store.project != nil && !store.showingArchive {
                scopeSwitcher
            }
            searchField
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 3) {
                    projectTree
                    if !currentProjectOnly && (!filtering || store.sidebarChats[nil]?.isEmpty == false) {
                        ordinarySection
                    }
                    if filtering && !hasFilteredMatches {
                        Text(store.search.isEmpty ? "暂无归档会话" : "没有匹配的会话")
                            .font(.caption)
                            .foregroundStyle(Color.inkSecondary.opacity(0.8))
                            .frame(maxWidth: .infinity, alignment: .center)
                            .padding(.vertical, 24)
                    }
                }
                .padding(.bottom, 10)
                .motion(.disclosure, value: expansion.ids)
            }
            bottomDock
        }
        .padding(.horizontal, 10)
        .padding(.bottom, 10)
        .frame(width: width)
        .background(Color.rail.ignoresSafeArea())
        .onChange(of: store.project) { _, id in
            if id == nil {
                scope = .all
            } else if currentProjectOnly {
                expandCurrentProject()
            }
        }
        .onChange(of: store.showingArchive) { _, archived in
            if archived { scope = .all }
        }
        .alert("删除项目？", isPresented: presenting($deletingProject), presenting: deletingProject) { folder in
            Button("取消", role: .cancel) {}
            Button("删除项目", role: .destructive) {
                Task { await store.deleteProject(folder.id) }
            }
        } message: { folder in
            Text("“\(folder.name)”中的会话会移到普通会话，项目文件会保留。项目设置将被删除，旧任务不能再恢复或写回。")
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
            Button { sidebar = false } label: {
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
    private var currentProjectOnly: Bool {
        scope == .project && store.project != nil && !store.showingArchive
    }
    private var visibleProjects: [Project] {
        guard currentProjectOnly, let id = store.project else { return store.projects }
        return store.projects.filter { $0.id == id }
    }
    private var hasFilteredMatches: Bool {
        if currentProjectOnly, let id = store.project {
            return store.sidebarChats[id]?.isEmpty == false
        }
        return store.sidebarChats.values.contains { !$0.isEmpty }
    }

    private var selectedScopeBackground: Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
                ? NSColor(white: 1, alpha: 0.15) : .white
        })
    }

    private var scopeSwitcher: some View {
        HStack(spacing: 2) {
            scopeButton("全部会话", selected: !currentProjectOnly) { scope = .all }
            scopeButton("当前项目", selected: currentProjectOnly) {
                scope = .project
                expandCurrentProject()
            }
        }
        .padding(3)
        .background(Color.ink.opacity(0.055), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .accessibilityLabel("会话列表范围")
    }

    private func scopeButton(_ title: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 11.5, weight: selected ? .medium : .regular))
                .foregroundStyle(selected ? Color.ink : Color.inkSecondary)
                .frame(maxWidth: .infinity)
                .frame(height: 25)
                .background(selected ? selectedScopeBackground : Color.clear, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(title == "当前项目" ? "侧栏只显示当前项目的会话" : "侧栏显示全部项目的会话")
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }

    private func expandCurrentProject() {
        if let id = store.project { expansion.ids.insert(id) }
    }

    @ViewBuilder private var projectTree: some View {
        sectionHeader(currentProjectOnly ? "当前项目" : (store.showingArchive ? "已归档 · 项目" : "项目")) {
            if !store.showingArchive {
                Button { panel = .project } label: { Image(systemName: "plus") }
                    .buttonStyle(SidebarIconStyle())
                    .help("新建项目")
                    .accessibilityLabel("新建项目")
                    .disabled(!store.online || store.sending)
            }
        }

        ForEach(visibleProjects) { folder in
            let matches = store.sidebarChats[folder.id]?.isEmpty == false
            if !filtering || matches {
                let expanded = filtering || expansion.ids.contains(folder.id)
                projectRow(folder, expanded: expanded)
                if expanded {
                    conversations(in: folder.id)
                        .padding(.leading, 28)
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
        }
    }

    private var ordinarySection: some View {
        VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 6) {
                Button {
                    store.openScope(nil)
                    focusComposer()
                } label: {
                    HStack(spacing: 6) {
                        Text(store.showingArchive ? "已归档 · 普通会话" : "普通会话")
                            .font(.callout.weight(.semibold))
                        taskIndicator(for: store.tasks.filter { $0.chat.project_id == nil })
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("所有助手未关联项目的对话")
                Spacer()
                if !store.showingArchive {
                    Button {
                        if store.project == nil { store.newChat() } else { store.select(nil) }
                        focusComposer()
                    } label: { Image(systemName: "plus") }
                    .buttonStyle(SidebarIconStyle())
                    .help("新建普通会话")
                    .accessibilityLabel("新建普通会话")
                    .disabled(!store.online || store.sending)
                }
            }
            .padding(.horizontal, 8)
            .padding(.top, 10)
            .padding(.bottom, 2)
            conversations(in: nil).padding(.leading, 16)
        }
    }

    private func presenting(_ project: Binding<Project?>) -> Binding<Bool> {
        Binding(get: { project.wrappedValue != nil }, set: { if !$0 { project.wrappedValue = nil } })
    }

    /// 项目与普通会话的标题行用同一套间距，两个分区看起来属于同一张列表。
    private func sectionHeader<Trailing: View>(
        _ title: String,
        @ViewBuilder trailing: () -> Trailing
    ) -> some View {
        HStack(spacing: 6) {
            Text(title).font(.callout.weight(.semibold))
            Spacer()
            trailing()
        }
        .padding(.horizontal, 8)
        .padding(.top, 10)
        .padding(.bottom, 2)
    }

    private func rowBackground(selected: Bool, hovered: Bool) -> Color {
        if selected { return .claySoft }
        return hovered ? Color.ink.opacity(0.042) : .clear
    }

    private func projectRow(_ folder: Project, expanded: Bool) -> some View {
        let inScope = store.project == folder.id
        let selected = inScope && store.active == nil
        let folderTasks = store.tasks.filter { $0.chat.project_id == folder.id }
        return HoverRow { hovered in
            HStack(spacing: 0) {
                // 整行一个按钮：只管理项目的展开/收起，不自动切换当前会话。
                Button {
                    if filtering {
                        // 搜索结果里点项目 = 定位到匹配的会话。
                        store.openScope(folder.id)
                        focusComposer()
                    } else if expanded {
                        expansion.ids.remove(folder.id)
                    } else {
                        // 只展开列表，不跳到项目下的任何会话；新建会话用行尾加号。
                        expansion.ids.insert(folder.id)
                    }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9.5, weight: .semibold))
                            .foregroundStyle(Color.inkSecondary)
                            .rotationEffect(.degrees(expanded ? 90 : 0))
                            .frame(width: 20, height: 31)
                        Text(folder.name)
                            .font(.callout.weight(selected ? .semibold : .regular))
                            .lineLimit(1)
                        Spacer(minLength: 0)
                        taskIndicator(for: folderTasks)
                    }
                    .frame(maxWidth: .infinity, minHeight: 31, alignment: .leading)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(folder.workspace_root ?? folder.name)
                .accessibilityLabel((filtering ? "打开项目 " : expanded ? "收起项目 " : "展开项目 ") + folder.name)

                if !filtering {
                    Button {
                        if inScope { store.newChat() } else { store.select(nil, project: folder.id) }
                        focusComposer()
                    } label: { Image(systemName: "plus") }
                    .buttonStyle(SidebarIconStyle())
                    .help("新建项目会话")
                    .accessibilityLabel("在 " + folder.name + " 新建会话")
                    .opacity(hovered || inScope ? 1 : 0)
                    .allowsHitTesting(hovered || inScope)
                }
            }
            .padding(.leading, 4)
            .padding(.trailing, 4)
            .background(rowBackground(selected: selected, hovered: hovered), in: RoundedRectangle(cornerRadius: 8))
            .overlay {
                if selected {
                    RoundedRectangle(cornerRadius: 8).stroke(Color.clayBorder, lineWidth: 1)
                }
            }
            .contextMenu {
                Button("新建项目会话", systemImage: "square.and.pencil") {
                    if inScope { store.newChat() } else { store.select(nil, project: folder.id) }
                    focusComposer()
                }
                #if DOGO_COLLABORATION && !DOGO_ROOM_PREVIEW
                ProjectRoomEntry(project: folder.id)
                #endif
                Button("项目设置…", systemImage: "folder.badge.gearshape") {
                    panel = .projectSettings(folder.id)
                }
                Divider()
                Button("删除项目…", systemImage: "trash", role: .destructive) {
                    deletingProject = folder
                }
            }
        }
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
            HoverRow { hovered in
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
                    .buttonStyle(RailButton(selected: selected, compact: true, selection: selection))
                    .contextMenu { chatMenu(chat) }

                    let showMenu = selected || hovered
                    Menu {
                        chatMenu(chat)
                    } label: {
                        SidebarIconLabel(name: "ellipsis")
                    }
                    .menuStyle(.borderlessButton)
                    .menuIndicator(.hidden)
                    .fixedSize()
                    .help("会话操作")
                    .accessibilityLabel("会话操作")
                    .accessibilityHidden(!showMenu)
                    .disabled(store.sending)
                    .opacity(store.sending ? 0.45 : (showMenu ? 1 : 0))
                    .allowsHitTesting(showMenu && !store.sending)
                }
            }
        }

        if matches.isEmpty && !filtering { emptyLabel }
    }

    private var bottomDock: some View {
        VStack(alignment: .leading, spacing: 3) {
            Divider().overlay(Color.hairline).padding(.bottom, 4)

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

private struct HoverRow<Content: View>: View {
    @LocalState private var hovered = false
    @ViewBuilder let content: (Bool) -> Content

    var body: some View {
        content(hovered)
            .onHover { hovered = $0 }
            .motion(.hover, value: hovered)
    }
}

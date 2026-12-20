import SwiftUI
import AppKit

struct ChatHeaderView<ChatMenu: View>: View {
    @EnvironmentObject var store: Workspace
    @Binding var sidebar: Bool
    let compact: Bool
    var inspectorTab: InspectorTab?
    var onToggleInspector: (InspectorTab) -> Void
    var onFocusSearch: () -> Void
    var onSettings: () -> Void
    var onMonitor: () -> Void
    @ViewBuilder var chatMenu: (Chat) -> ChatMenu

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                if !sidebar {
                    Button {
                        withAnimation(.easeOut(duration: 0.16)) { sidebar = true }
                    } label: {
                        Image(systemName: "sidebar.left")
                    }
                    .buttonStyle(ToolbarIconStyle())
                    .help("展开侧栏")
                    .accessibilityLabel("展开侧栏")
                }

                VStack(alignment: .leading, spacing: 2) {
                    Text(store.active?.title ?? "新会话")
                        .font(.system(size: 15, weight: .semibold))
                        .lineLimit(1)
                    headerSubtitle
                }

                Spacer()

                HStack(spacing: 4) {
                    if store.active != nil {
                        Button { onToggleInspector(.trace) } label: {
                            Image(systemName: "chart.bar.xaxis")
                        }
                        .buttonStyle(ToolbarIconStyle(active: inspectorTab == .trace))
                        .help("执行追踪与记录")
                        .accessibilityLabel("执行追踪与记录")

                        if DesktopSchedule.available {
                            Button { onToggleInspector(.schedule) } label: {
                                Image(systemName: "calendar.badge.clock")
                            }
                            .buttonStyle(ToolbarIconStyle(active: inspectorTab == .schedule))
                            .help("会话计划")
                            .accessibilityLabel("会话计划")
                        }
                    }

                    if store.project != nil && ClientFeatures.isVisible(.memory) {
                        Button { onToggleInspector(.notes) } label: {
                            Image(systemName: "book")
                        }
                        .buttonStyle(ToolbarIconStyle(active: inspectorTab == .notes))
                        .help("项目笔记")
                        .accessibilityLabel("项目笔记")
                    }

                    if DesktopTerminal.available {
                        Button { onToggleInspector(.terminals) } label: {
                            Image(systemName: "terminal")
                        }
                        .buttonStyle(ToolbarIconStyle(active: inspectorTab == .terminals))
                        .keyboardShortcut("t", modifiers: [.command, .shift])
                        .help("终端与后台服务")
                        .accessibilityLabel("终端与后台服务")
                    } else {
                        Button { onToggleInspector(.processes) } label: {
                            Image(systemName: "list.bullet.rectangle")
                        }
                        .buttonStyle(ToolbarIconStyle(active: inspectorTab == .processes))
                        .help("后台进程与停止")
                        .accessibilityLabel("后台进程")
                    }

                    DesktopPreview.openHTML()

                    Button {
                        withAnimation(.easeOut(duration: 0.16)) { sidebar = true }
                        onFocusSearch()
                    } label: {
                        Image(systemName: "magnifyingglass")
                    }
                    .buttonStyle(ToolbarIconStyle())
                    .keyboardShortcut("f")
                    .help("搜索标题和消息")
                    .accessibilityLabel("搜索标题和消息")

                    if store.active != nil || !sidebar {
                        Menu {
                            if let chat = store.active {
                                chatMenu(chat).disabled(store.sending)
                            }
                            if !sidebar {
                                Divider()
                                #if DOGO_PLUGIN_MONITOR
                                if ClientFeatures.isVisible(.monitor) {
                                    Button("运行监视", action: onMonitor).keyboardShortcut("j")
                                }
                                #endif
                                Button("设置", action: onSettings).keyboardShortcut(",").disabled(store.sending)
                            }
                        } label: {
                            Image(systemName: "ellipsis")
                                .font(.system(size: 13.5))
                                .frame(width: 28, height: 28)
                                .contentShape(Rectangle())
                        }
                        .menuStyle(.borderlessButton)
                        .menuIndicator(.hidden)
                        .tint(.inkSecondary)
                        .fixedSize()
                        .help("更多")
                        .accessibilityLabel("更多")
                    }
                }
            }
            .padding(.horizontal, 20)
            .frame(height: 54)
            Divider().overlay(Color.hairline)
        }
    }

    @ViewBuilder private var headerSubtitle: some View {
        HStack(spacing: 6) {
            if let folder = store.folder {
                Label(folder.name, systemImage: "folder")
                    .lineLimit(1)
                if store.selectedSpace != nil {
                    Text("·")
                    Text(store.spaceLabel).lineLimit(1).truncationMode(.middle)
                }
            } else {
                Label("普通会话", systemImage: "bubble.left.and.bubble.right").lineLimit(1)
            }

            if let chat = store.active, !compact {
                Text("·")
                Menu {
                    ForEach(store.agents.filter { $0.id != chat.default_agent_id }) { choice in
                        Button("交接给 " + choice.displayName(in: store.models)) {
                            Task { await store.change(chat, ["default_agent_id": choice.id]) }
                        }
                    }
                } label: {
                    let owner = store.agents.first { $0.id == chat.default_agent_id }?.name ?? "助手"
                    HStack(spacing: 3) {
                        Text("负责：" + owner).lineLimit(1).truncationMode(.middle)
                        if store.agents.count > 1 {
                            Image(systemName: "chevron.down").font(.system(size: 8.5, weight: .semibold))
                        }
                    }
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .tint(.inkSecondary)
                .frame(maxWidth: 155, alignment: .leading)
                .fixedSize()
                .disabled(store.sending || store.agents.count < 2)
                .help("当前会话默认负责助手，点击可交接")
            }
        }
        .font(.caption)
        .foregroundStyle(Color.inkSecondary)
    }
}

struct EmptyWelcomeView: View {
    @EnvironmentObject var store: Workspace

    var body: some View {
        VStack(spacing: 12) {
            HStack(spacing: 12) {
                Mark(size: 36)
                Text("今天想做点什么？")
                    .font(.system(size: 29, weight: .medium, design: .serif))
                    .foregroundStyle(Color.ink)
            }
            if let selected = store.selected {
                HStack(spacing: 6) {
                    Text(selected.displayName(in: store.models, override: store.inference?.model))
                    Text("·")
                    Text(store.folder.map { $0.name + (store.selectedSpace != nil ? " / " + store.spaceLabel : "") } ?? "默认工作目录")
                }
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .background(Color.rail.opacity(0.85), in: Capsule())
                .overlay(Capsule().stroke(Color.hairline, lineWidth: 1))
            }
        }
        .lineLimit(1)
        .padding(.bottom, 22)
    }
}

struct SuggestionPillsView: View {
    @EnvironmentObject var store: Workspace
    var onFocusComposer: () -> Void

    private let items: [(title: String, icon: String, tint: Color, prompt: String)] = [
        ("分析代码", "chevron.left.forwardslash.chevron.right", Color(red: 0.35, green: 0.48, blue: 0.66), "请分析以下代码的执行逻辑与潜在问题：\n"),
        ("整理思路", "lightbulb", Color(red: 0.74, green: 0.50, blue: 0.17), "请帮我梳理以下想法，提炼关键问题与可行方向：\n"),
        ("润色文字", "pencil.line", Color(red: 0.56, green: 0.43, blue: 0.68), "请保持原意，帮我润色并优化以下文字表达：\n"),
        ("制定计划", "checklist", Color(red: 0.24, green: 0.51, blue: 0.46), "请帮我制定一份清晰可执行的分步计划，目标是：\n")
    ]

    var body: some View {
        HStack(spacing: 8) {
            ForEach(items, id: \.title) { item in
                Button {
                    guard store.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
                    store.draft = item.prompt
                    onFocusComposer()
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: item.icon)
                            .font(.caption)
                            .foregroundStyle(item.tint)
                        Text(item.title)
                            .font(.callout)
                            .foregroundStyle(Color.inkSecondary)
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 7)
                    .background(Color.surface.opacity(0.9), in: Capsule())
                    .overlay(Capsule().stroke(Color.hairline, lineWidth: 1))
                }
                .buttonStyle(.plain)
            }
        }
        .padding(.top, 14)
    }
}

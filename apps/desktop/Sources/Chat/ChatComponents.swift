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
                                Button("设置", action: onSettings).keyboardShortcut(",")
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

            if let group = store.active?.branch_group {
                let branches = store.chats.filter { $0.branch_group == group }.sorted { $0.id < $1.id }
                if branches.count > 1, let index = branches.firstIndex(where: { $0.id == store.active?.id }) {
                    Divider().frame(height: 12)
                    Button { store.select(branches[index - 1]) } label: { Image(systemName: "chevron.left") }
                        .disabled(index == 0).help("上一分支")
                    Menu {
                        ForEach(Array(branches.enumerated()), id: \.element.id) { offset, branch in
                            Button("\(offset + 1) · \(branch.title)") { store.select(branch) }
                        }
                    } label: { Text("分支 \(index + 1)/\(branches.count)") }
                    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                    Button { store.select(branches[index + 1]) } label: { Image(systemName: "chevron.right") }
                        .disabled(index + 1 == branches.count).help("下一分支")
                }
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
                Text(store.folder.map { "在 " + $0.name + " 中开始" } ?? "今天想做点什么？")
                    .font(.system(size: 29, weight: .medium, design: .serif))
                    .foregroundStyle(Color.ink)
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
        ("了解仓库", "folder", .statusInfo, "阅读项目说明和主要入口，概括目录结构与运行方式。"),
        ("审查改动", "text.magnifyingglass", .statusWarning, "审查工作区尚未提交的改动，优先指出可能引入的缺陷和遗漏的测试。"),
        ("排查失败", "ladybug", .clay, "请复现并定位这个问题，先给出证据和最小修复建议。"),
        ("运行测试", "checkmark.circle", .statusSuccess, "查看仓库的测试说明，运行相关测试并汇总失败原因。")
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

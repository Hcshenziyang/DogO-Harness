import SwiftUI

enum InspectorTab: String, CaseIterable {
    case trace = "执行追踪"
    case notes = "项目笔记"
    case schedule = "会话计划"
    case terminals = "终端"
    case processes = "后台进程"

    var icon: String {
        switch self {
        case .trace: "chart.bar.xaxis"
        case .notes: "book"
        case .schedule: "calendar.badge.clock"
        case .terminals: "terminal"
        case .processes: "list.bullet.rectangle"
        }
    }
}

struct InspectorView: View {
    @EnvironmentObject var store: Workspace
    @Binding var tab: InspectorTab?
    @Binding var trace: TraceFocus?
    let drafts: InspectorDrafts

    static func allowed(_ tab: InspectorTab, active: Bool, project: Bool) -> Bool {
        switch tab {
        case .trace: return active
        case .notes: return ClientFeatures.isVisible(.memory) && project
        case .schedule: return DesktopSchedule.available && active
        case .terminals: return DesktopTerminal.available
        case .processes: return !DesktopTerminal.available
        }
    }

    private var availableTabs: [InspectorTab] {
        InspectorTab.allCases.filter { Self.allowed($0, active: store.active != nil, project: store.project != nil) }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                ForEach(availableTabs, id: \.self) { item in
                    let selected = tab == item
                    Button {
                        if item == .trace { trace = nil }
                        tab = item
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: item.icon).font(.caption)
                            Text(item == .schedule ? "计划" : item.rawValue).font(.caption.weight(selected ? .semibold : .medium))
                        }
                        .foregroundStyle(selected ? Color.clay : Color.inkSecondary)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 6)
                        .background(selected ? Color.claySoft : .clear, in: Capsule())
                        .overlay(Capsule().stroke(selected ? Color.clayBorder : .clear, lineWidth: 1))
                    }
                    .buttonStyle(.plain)
                }
                Spacer()
                Button {
                    withAnimation(.easeOut(duration: 0.16)) { tab = nil }
                } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(ToolbarIconStyle())
                .accessibilityLabel("完成")
                .help("关闭检查器")
                .keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 14)
            .frame(height: 54)
            .background(Color.rail.opacity(0.45))

            Divider().overlay(Color.hairline)

            Group {
                switch tab {
                case .trace:
                    if let chat = store.active {
                        RunHistoryView(
                            api: store.api,
                            conversationID: chat.id,
                            children: store.history?.children ?? [],
                            focusedRun: trace?.run(in: chat.id),
                            onShowAll: { trace = nil },
                            embedded: true,
                            onClose: { tab = nil }
                        )
                        .id(chat.id)
                    }
                case .notes:
                    #if DOGO_PLUGIN_MEMORY
                    if ClientFeatures.isVisible(.memory), let project = store.project {
                        ProjectNotes(project: project, draft: drafts.note(for: project))
                            .id(project)
                    }
                    #else
                    EmptyView()
                    #endif
                case .schedule:
                    if let chat = store.active {
                        DesktopSchedule.editor(chatID: chat.id, draft: drafts.schedule(for: chat.id))
                            .id(chat.id)
                    }
                case .terminals:
                    if DesktopTerminal.available {
                        DesktopTerminal.panel(project: store.project, onClose: { tab = nil })
                            .id(store.project)
                    }
                case .processes:
                    BackgroundProcesses(project: store.project, embedded: true, onClose: { tab = nil })
                        .id(store.project)
                case nil:
                    EmptyView()
                }
            }
            .padding(16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .frame(width: DesktopLayout.inspector)
        .background(Color.paper)
        .onChange(of: availableTabs) { _, allowed in
            if let current = tab, !allowed.contains(current) {
                tab = allowed.first
            }
        }
    }
}

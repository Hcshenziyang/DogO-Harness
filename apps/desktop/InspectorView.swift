import SwiftUI

enum InspectorTab: String, CaseIterable {
    case trace = "执行追踪"
    case notes = "项目笔记"
    case schedule = "会话计划"
    case terminals = "终端"

    var icon: String {
        switch self {
        case .trace: "chart.bar.xaxis"
        case .notes: "book"
        case .schedule: "calendar.badge.clock"
        case .terminals: "terminal"
        }
    }
}

struct InspectorView: View {
    @EnvironmentObject var store: Workspace
    @Binding var tab: InspectorTab?
    @Binding var trace: TraceFocus?
    let drafts: InspectorDrafts

    private var availableTabs: [InspectorTab] {
        InspectorTab.allCases.filter { item in
            switch item {
            case .trace, .schedule: store.active != nil
            case .notes: store.project != nil
            case .terminals: true
            }
        }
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
                    if let project = store.project {
                        ProjectNotes(project: project, draft: drafts.note(for: project))
                            .id(project)
                    }
                case .schedule:
                    if let chat = store.active {
                        ConversationSchedule(chatID: chat.id, draft: drafts.schedule(for: chat.id))
                            .id(chat.id)
                    }
                case .terminals:
                    Terminals(project: store.project, embedded: true, onClose: { tab = nil })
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
                tab = nil
            }
        }
    }
}

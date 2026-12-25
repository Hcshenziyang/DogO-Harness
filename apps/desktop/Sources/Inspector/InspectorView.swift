import SwiftUI

enum InspectorTab: String, CaseIterable {
    case trace = "执行追踪"
    case delegates = "子助手"
    case processes = "后台进程"

    var icon: String {
        switch self {
        case .trace: "chart.bar.xaxis"
        case .delegates: "person.2"
        case .processes: "list.bullet.rectangle"
        }
    }
}

struct InspectorView: View {
    @EnvironmentObject var store: Workspace
    @Binding var tab: InspectorTab?
    @Binding var trace: TraceFocus?
    var width: CGFloat = DesktopLayout.inspector

    static func allowed(_ tab: InspectorTab, active: Bool, project: Bool) -> Bool {
        switch tab {
        case .trace, .delegates: return active
        case .processes: return true
        }
    }

    private var availableTabs: [InspectorTab] {
        InspectorTab.allCases.filter { Self.allowed($0, active: store.active != nil, project: store.project != nil) }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 4) {
                ForEach(availableTabs, id: \.self) { item in
                    Button {
                        if item == .trace { trace = nil }
                        tab = item
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: item.icon)
                            Text(item.rawValue)
                        }
                    }
                    .buttonStyle(InspectorTabStyle(selected: tab == item))
                }
                Spacer(minLength: 4)
                Button {
                    tab = nil
                } label: {
                    Image(systemName: "xmark")
                }
                .buttonStyle(ToolbarIconStyle())
                .accessibilityLabel("关闭检查器")
                .help("关闭检查器")
                .keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, 12)
            .frame(height: 48)
            .background(Color.rail.opacity(0.35))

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
                case .delegates:
                    if let chat = store.active {
                        DelegationsView(chat: chat, children: store.history?.children ?? [])
                            .id(chat.id)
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
        .frame(width: width)
        .background(Color.paper)
        .onChange(of: availableTabs) { _, allowed in
            if let current = tab, !allowed.contains(current) {
                tab = allowed.first
            }
        }
    }
}

private struct InspectorTabStyle: ButtonStyle {
    let selected: Bool

    func makeBody(configuration: Configuration) -> some View {
        TabLabel(configuration: configuration, selected: selected)
    }

    private struct TabLabel: View {
        let configuration: ButtonStyle.Configuration
        let selected: Bool
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false

        var body: some View {
            configuration.label
                .font(.system(size: 12, weight: selected ? .medium : .regular))
                .foregroundStyle(selected ? Color.ink : Color.inkSecondary)
                .padding(.horizontal, 8)
                .frame(height: 28)
                .background(
                    selected ? Color.ink.opacity(0.075) : (hover && isEnabled ? Color.ink.opacity(0.045) : Color.clear),
                    in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                )
                .contentShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
                .opacity(!isEnabled ? 0.45 : configuration.isPressed ? 0.72 : 1)
                .motion(.state, value: selected)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
        }
    }
}

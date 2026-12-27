import SwiftUI

/// 窗口内导航。返回聊天不终止已提交的本会话讨论，其他会话不会复用它的控制器。
@MainActor
private final class RoomNavigation: ObservableObject {
    @Published var available = false
    @Published var page: RoomController?
    @Published private(set) var pending = [Int: RoomController]()

    func present(_ store: Workspace) {
        guard available, !store.sending, store.active?.archived != true else { return }
        pending = pending.filter { $0.value.busy || $0.value.saveFailed }
        page = store.active.flatMap { pending[$0.id] } ?? RoomController(store: store)
    }

    func close() {
        if let desk = page, let id = desk.chat?.id {
            pending[id] = desk.busy || desk.saveFailed ? desk : nil
        }
        page = nil
    }
}

struct ConversationRoomHost: ViewModifier {
    @ObservedObject var store: Workspace
    @StateObject private var route = RoomNavigation()

    func body(content: Content) -> some View {
        content
            .environmentObject(route)
            .disabled(route.page != nil)
            .accessibilityHidden(route.page != nil)
            .overlay {
                if let desk = route.page {
                    ConversationRoom(desk: desk, close: { route.close() })
                        .id(ObjectIdentifier(desk))
                        .environmentObject(store)
                }
            }
            .task(id: store.online) {
                guard store.online else { route.available = false; return }
                let caps: RoomCapabilities? = try? await store.api.read("capabilities")
                if !Task.isCancelled { route.available = caps?.plugins.contains("collaboration") == true }
            }
            .onChange(of: store.active?.id) { _, value in
                if let desk = route.page, !desk.starting && desk.chat?.id != value { route.close() }
            }
    }
}

struct CollaborationEntry: View {
    @EnvironmentObject private var store: Workspace
    @EnvironmentObject private var route: RoomNavigation
    let compact: Bool

    var body: some View {
        if route.available, store.active?.archived != true, store.active?.parent_call_id == nil {
            Button { route.present(store) } label: {
                HStack(spacing: 5) {
                    if let id = store.active?.id, let desk = route.pending[id] {
                        RoomActivity(desk: desk)
                    } else { Image(systemName: "person.3") }
                    if !compact { Text("协作室").font(.callout.weight(.medium)) }
                }
                .foregroundStyle(Color.clay)
                .padding(.horizontal, compact ? 6 : 10).frame(height: 28)
                .background(Color.claySoft, in: Capsule())
                .contentShape(Capsule())
            }
            .buttonStyle(.plain).disabled(store.sending || store.managingData)
            .accessibilityLabel("协作室").help("围绕当前会话讨论，带回结论")
        }
    }
}

private struct RoomActivity: View {
    @ObservedObject var desk: RoomController
    var body: some View {
        if desk.busy { ProgressView().controlSize(.small) }
        else { Image(systemName: desk.issue == nil ? "checkmark.circle" : "exclamationmark.circle") }
    }
}

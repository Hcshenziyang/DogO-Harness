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

    func presentProject(_ store: Workspace, project: Int, area: RoomArea) {
        guard available, !store.sending, !store.managingData else { return }
        if store.project != project || store.active?.archived == true || store.active?.parent_call_id != nil {
            store.select(nil, project: project)
        }
        guard store.project == project else { return }
        present(store)
        page?.area = area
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
            .disabled(route.page != nil)
            .accessibilityHidden(route.page != nil)
            .overlay {
                if let desk = route.page {
                    ConversationRoom(desk: desk, close: { route.close() })
                        .id(ObjectIdentifier(desk))
                        .environmentObject(store)
                }
            }
            // 主界面入口和覆盖层里的项目选择器需要同一个窗口导航对象。
            .environmentObject(route)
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

struct ProjectRoomEntry: View {
    @EnvironmentObject private var store: Workspace
    @EnvironmentObject private var route: RoomNavigation
    let project: Int

    var body: some View {
        if route.available {
            Button("项目研讨", systemImage: "text.magnifyingglass") {
                route.presentProject(store, project: project, area: .research)
            }.disabled(store.sending || store.managingData)
            Button("项目协作", systemImage: "point.3.connected.trianglepath.dotted") {
                route.presentProject(store, project: project, area: .execution)
            }.disabled(store.sending || store.managingData)
        }
    }
}

struct ProjectChooser: View {
    @EnvironmentObject private var store: Workspace
    @EnvironmentObject private var route: RoomNavigation
    @EnvironmentObject private var desk: RoomController
    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "folder").font(.system(size: 32, weight: .light)).foregroundStyle(Color.clay)
            Text("选择一个项目").font(.title2.weight(.semibold))
            Text("从项目工作目录取证和协作，普通会话的草稿会保留。").foregroundStyle(Color.inkSecondary)
            if store.projects.isEmpty {
                Text("请先返回侧栏创建项目并关联工作目录。")
            } else {
                ScrollView {
                    ForEach(store.projects) { folder in
                        Button {
                            let area = desk.area
                            Task { [desk, route, store] in
                                guard await desk.persist(), route.page === desk, desk.area == area else { return }
                                route.presentProject(store, project: folder.id, area: area)
                            }
                        } label: {
                            HStack {
                                Label(folder.name, systemImage: "folder")
                                Spacer()
                                Image(systemName: "chevron.right")
                            }
                        }.buttonStyle(RailButton())
                    }
                }.frame(width: 370, height: min(320, CGFloat(store.projects.count * 42)))
            }
        }.frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

private struct RoomActivity: View {
    @ObservedObject var desk: RoomController
    var body: some View {
        if desk.busy { ProgressView().controlSize(.small) }
        else { Image(systemName: desk.issue == nil ? "checkmark.circle" : "exclamationmark.circle") }
    }
}

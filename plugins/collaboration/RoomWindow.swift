import SwiftUI
import AppKit

/// 同一个会话的全页工作区。在原窗口返回、选段与带回草稿，不重新启动服务。
struct ConversationRoom: View {
    @ObservedObject var desk: RoomController
    let close: () -> Void
    @StateObject private var work: ProjectController
    @LocalState private var leaveUnsaved = false

    init(desk: RoomController, close: @escaping () -> Void) {
        self.desk = desk
        self.close = close
        _work = StateObject(wrappedValue: ProjectController(desk: desk))
    }
    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            if let message = desk.issue {
                HStack {
                    Image(systemName: "exclamationmark.circle")
                    Text(message).lineLimit(3).textSelection(.enabled)
                    Spacer()
                    if desk.saveFailed && desk.room != nil {
                        Button("重试保存") { Task { await desk.persist() } }.disabled(desk.busy)
                    } else {
                        Button("重新连接") { Task { await desk.connect() } }.disabled(desk.busy || desk.connecting)
                    }
                    Button { desk.issue = nil } label: { Image(systemName: "xmark") }.buttonStyle(.plain)
                }.padding(12).foregroundStyle(Color.statusWarning).background(Color.surfaceMuted)
            }
            if desk.area != .text {
                ProjectWorkspace(close: close)
            } else if let room = desk.room {
                if let (r, answer) = room.interrupted.last {
                    RoomAttention(title: "\(room.displayName(answer.seat)) · 第 \(r+1) 轮\(answer.state.label)",
                                  action: "查看发言") { desk.showAnswer(round: r, seat: answer.seat) }
                }
                if desk.page == .compare {
                    RoomComparison().id(room.id)
                } else {
                    HStack(spacing: 0) {
                        // 只在用户主动编辑共创稿时并排保留原文，平时只显示对话。
                        if desk.page == .draft {
                            RoomDocument(close: close).frame(minWidth: 355, idealWidth: 500, maxWidth: 610)
                                .background(Color.surface)
                            Divider()
                        }
                        RoomDiscussion().id(room.id).frame(minWidth: 410, maxWidth: .infinity)
                    }
                }
            } else {
                RoomEditor().disabled(desk.starting || desk.switching)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color.ink).background(Color.paper.ignoresSafeArea()).tint(.clay)
        .environmentObject(desk)
        .environmentObject(work)
        .confirmationDialog("还有修改未保存。可以先复制或导出文稿。", isPresented: $leaveUnsaved, titleVisibility: .visible) {
            Button("继续编辑", role: .cancel) {}
            Button("放弃本窗口的未保存修改并返回", role: .destructive) {
                desk.discardUnsaved()
                close()
            }
        }
        .task { await desk.connect() }
        .onDisappear { Task { await desk.persist() } }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in Task { await desk.persist() } }
    }

    private var reading: Bool { desk.area == .text ? desk.room != nil : work.plan != nil }

    private var header: some View {
        HStack(spacing: 9) {
            Button {
                Task {
                    if await desk.persist() { close() }
                    else if !desk.busy { leaveUnsaved = true }
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "chevron.backward").font(.callout.weight(.medium))
                    if !reading {
                        Text(desk.sessionTitle).lineLimit(1).truncationMode(.tail).frame(maxWidth: 125, alignment: .leading)
                    }
                }.frame(minWidth: 24, minHeight: 30).contentShape(Rectangle())
            }.buttonStyle(.plain).foregroundStyle(Color.inkSecondary)
                .help("返回会话 · \(desk.sessionTitle)").accessibilityLabel("返回会话")
                .disabled(desk.starting || desk.switching || work.busy)
            if !reading { Divider().frame(height: 16) }
            Text("协作室").font(.system(size: 16, weight: .semibold)).fixedSize()
            #if DOGO_ROOM_PREVIEW
            Text("本机体验").font(.caption).foregroundStyle(Color.inkSecondary)
            #else
            if reading {
                Text("/").foregroundStyle(Color.inkSecondary.opacity(0.55))
                areaPicker.pickerStyle(.menu).controlSize(.small).frame(width: 99)
            } else {
                areaPicker.pickerStyle(.segmented).frame(width: 256)
            }
            #endif
            if desk.area == .text {
                textControls
            } else {
                if let plan = work.plan {
                    ProjectToolbar(plan: plan, close: close).id(plan.id)
                } else {
                    Spacer(minLength: 4)
                }
                ProjectCommands()
            }
        }.padding(.horizontal, 16).frame(height: 52).background(Color.surfaceMuted)
    }

    private var areaPicker: some View {
        Picker("协作类型", selection: Binding(get: { desk.area }, set: work.switchArea)) {
            ForEach(RoomArea.allCases, id: \.self) { Text($0.rawValue).tag($0) }
        }
        .labelsHidden().disabled(desk.busy || desk.starting || work.busy || desk.switching)
    }

    @ViewBuilder private var textControls: some View {
        if let room = desk.room {
            Text(room.freeDiscussion == true ? "圆桌 · 自由讨论" : room.mode.title)
                .font(.callout).foregroundStyle(Color.inkSecondary).lineLimit(1)
            Spacer(minLength: 0)
            if desk.busy {
                ProgressView().controlSize(.small)
                Button(desk.stopping ? "正在停止" : "停止") { desk.stop() }.disabled(desk.stopping)
            }
            if desk.page != .conversation {
                Button { desk.page = .conversation } label: {
                    Label("回到对话", systemImage: "arrow.uturn.backward")
                }.buttonStyle(.plain).foregroundStyle(Color.clay)
            }
            if desk.page != .draft {
                Button { desk.page = .draft } label: {
                    Label("共创稿", systemImage: "doc.text")
                }.buttonStyle(.plain).font(.callout)
            }
            RoomDetails(room: room).id(room.id)
        } else {
            Spacer(minLength: 4)
            ViewThatFits(in: .horizontal) {
                RoomModeTabs().fixedSize()
                Picker("讨论模式", selection: $desk.mode) {
                    ForEach(RoomMode.allCases, id: \.self) { Text($0.title).tag($0) }
                }.labelsHidden().frame(width: 115)
            }.disabled(desk.starting || desk.switching)
        }
        Button { desk.historyOpen.toggle() } label: {
            Image(systemName: "clock.arrow.circlepath")
        }.buttonStyle(ToolbarIconStyle()).disabled(desk.busy || desk.connecting || desk.starting || desk.switching)
            .accessibilityLabel("讨论历史").help("已保存在本机的讨论")
            .popover(isPresented: $desk.historyOpen, arrowEdge: .bottom) { history }
        if desk.room != nil && !desk.busy {
            Button { Task { await desk.open(nil) } } label: { Image(systemName: "plus") }
                .buttonStyle(ToolbarIconStyle()).accessibilityLabel("新讨论").help("新讨论")
                .disabled(desk.starting || desk.switching)
        }
    }

    private var history: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("本会话的讨论").font(.headline).padding(.horizontal, 10).padding(.top, 4)
            if desk.history.isEmpty {
                Text("发起讨论后会自动存入当前会话。").foregroundStyle(Color.inkSecondary).padding(10)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 2) {
                        ForEach(desk.history) { item in
                            Button { Task { await desk.open(item.id) } } label: {
                                HStack {
                                    Text(item.title).lineLimit(1).truncationMode(.tail)
                                    Spacer()
                                    Text(item.date, style: .date).font(.caption).foregroundStyle(Color.inkSecondary)
                                }
                            }.buttonStyle(RailButton(selected: desk.room?.id == item.id))
                        }
                    }
                }.frame(height: CGFloat(min(8, desk.history.count)) * 38)
            }
        }.padding(10).frame(width: 350)
    }
}

struct RoomPrimary: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.system(size: 14, weight: .semibold))
            .foregroundStyle(Color.paper).padding(.horizontal, 18).frame(height: 38)
            .background(Color.ink, in: RoundedRectangle(cornerRadius: 9))
            .opacity(!enabled ? 0.44 : configuration.isPressed ? 0.78 : 1)
    }
}

/// 会话引用一律由人选择。发起后只读展示当时实际共享的文字。
struct RoomQuotes: View {
    @EnvironmentObject var desk: RoomController
    let fixed: [RoomExcerpt]?
    @LocalState private var expanded = false
    var body: some View {
        let rows = fixed ?? desk.excerpts
        let count = fixed?.count ?? desk.selected.count
        Button { expanded.toggle() } label: {
            Label(fixed != nil ? "已引 \(count) 条" : count == 0 ? "引用当前会话" : "已选 \(count) 条会话消息", systemImage: "quote.bubble")
                .font(.callout).foregroundStyle(Color.clay)
        }
        .buttonStyle(.plain)
        .popover(isPresented: $expanded, arrowEdge: fixed == nil ? .top : .bottom) {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Text(fixed == nil ? "选择要分享的正文" : "本次讨论引用的正文").font(.headline)
                    Spacer()
                    if fixed == nil && count > 0 { Button("清空") { desk.selected.removeAll() } }
                    Button("完成") { expanded = false }.keyboardShortcut(.defaultAction)
                }
                if fixed == nil {
                    Text("最近四轮，最多八条。所有参会模型都能看到勾选的文字。")
                        .foregroundStyle(Color.inkSecondary).font(.callout)
                }
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        ForEach(rows) { row in
                            HStack(alignment: .top, spacing: 9) {
                                if fixed == nil {
                                    Toggle("引用\(row.name)的消息", isOn: Binding(get: { desk.selected.contains(row.id) }, set: {
                                        if $0 { desk.selected.insert(row.id) } else { desk.selected.remove(row.id) }
                                    })).labelsHidden().toggleStyle(.checkbox)
                                }
                                VStack(alignment: .leading, spacing: 5) {
                                    Text(row.name).font(.caption).foregroundStyle(Color.inkSecondary)
                                    Text(verbatim: row.content).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                                }.frame(maxWidth: .infinity, alignment: .leading)
                            }
                        }
                    }
                }
            }.padding(18).frame(width: 408, height: 365)
        }
    }
}

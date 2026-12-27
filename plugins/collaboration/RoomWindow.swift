import SwiftUI
import AppKit

/// 同一个会话的全页工作区。在原窗口返回、选段与带回草稿，不重新启动服务。
struct ConversationRoom: View {
    @ObservedObject var desk: RoomController
    let close: () -> Void
    @LocalState private var leaveUnsaved = false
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
            if desk.room != nil && desk.page == .compare {
                RoomComparison().id(desk.room?.id)
            } else {
                GeometryReader { geo in
                    HStack(spacing: 0) {
                        if desk.room != nil && desk.page == .draft { RoomDocument(close: close) }
                        else { RoomTable() }
                        Divider()
                        Group {
                            if desk.room == nil { RoomSetup() }
                            else { RoomDiscussion().id(desk.room?.id) }
                        }
                        .frame(width: max(353, min(520, geo.size.width * (desk.room == nil ? 0.37 : 0.41))))
                        .background(Color.surface)
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .foregroundStyle(Color.ink).background(Color.paper.ignoresSafeArea()).tint(.clay)
        .environmentObject(desk)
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

    private var header: some View {
        HStack(spacing: 11) {
            Button {
                Task {
                    if await desk.persist() { close() }
                    else if !desk.busy { leaveUnsaved = true }
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "chevron.backward").font(.callout.weight(.medium))
                    Text(desk.sessionTitle).lineLimit(1).truncationMode(.tail)
                }.frame(maxWidth: 152, alignment: .leading)
            }.buttonStyle(.plain).foregroundStyle(Color.inkSecondary)
                .help("返回会话 · \(desk.sessionTitle)").accessibilityLabel("返回会话")
                .disabled(desk.starting || desk.switching)
            Text("协作室").font(.system(size: 16, weight: .semibold))
            #if DOGO_ROOM_PREVIEW
            Text("本机体验").font(.caption).foregroundStyle(Color.inkSecondary)
            #endif
            Button { desk.historyOpen.toggle() } label: {
                Image(systemName: "clock.arrow.circlepath")
            }.buttonStyle(ToolbarIconStyle()).disabled(desk.busy || desk.connecting || desk.starting || desk.switching)
                .accessibilityLabel("讨论历史").help("已保存在本机的讨论")
                .popover(isPresented: $desk.historyOpen, arrowEdge: .bottom) { history }
            if let record = desk.room, !record.context.isEmpty {
                RoomQuotes(fixed: record.context)
            }
            Spacer()
            if desk.room != nil {
                Picker("协作视图", selection: $desk.page) {
                    ForEach(RoomPage.allCases, id: \.self) { page in Text(page.rawValue).tag(page) }
                }
                .pickerStyle(.segmented).labelsHidden().frame(width: 243)
                Spacer()
                if desk.busy {
                    ProgressView().controlSize(.small)
                    Button(desk.stopping ? "正在停止" : "停止") { desk.stop() }.disabled(desk.stopping)
                } else {
                    Button { Task { await desk.open(nil) } } label: { Label("新讨论", systemImage: "plus") }
                        .disabled(desk.starting || desk.switching)
                }
            } else {
                Button { Task { await desk.connect() } } label: {
                    Label("刷新成员", systemImage: "arrow.clockwise")
                }.buttonStyle(.plain).font(.callout).foregroundStyle(Color.inkSecondary)
                    .disabled(desk.connecting)
            }
        }
        .padding(.horizontal, 22).frame(height: 56).background(Color.paper)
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

private struct RoomSetup: View {
    @EnvironmentObject private var desk: RoomController
    @FocusState private var inQuestion: Bool

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 19) {
                    Text("发起讨论").font(.system(size: 23, weight: .semibold))
                    VStack(alignment: .leading, spacing: 9) {
                        Picker("模式", selection: $desk.mode) {
                            ForEach(RoomMode.allCases, id: \.self) { mode in Text(mode.title).tag(mode) }
                        }
                        .labelsHidden().pickerStyle(.segmented)
                        Text(desk.mode.detail).foregroundStyle(Color.inkSecondary).font(.callout)
                    }
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text("议题").font(.headline)
                            Spacer()
                            if !desk.store.draft.isEmpty && desk.question.isEmpty {
                                Button("带入草稿") { desk.question = desk.store.draft }
                                    .help("只带入会话输入框里的文字，不包含附件")
                                    .buttonStyle(.plain).foregroundStyle(Color.clay)
                            }
                        }
                        TextEditor(text: $desk.question)
                            .font(.system(size: 15)).lineSpacing(3).focused($inQuestion)
                            .scrollContentBackground(.hidden).padding(9).frame(height: 108)
                            .overlay(alignment: .topLeading) {
                                if desk.question.isEmpty {
                                    Text("希望大家一起解决什么问题？")
                                        .font(.system(size: 15)).padding(.horizontal, 14).padding(.vertical, 9)
                                        .foregroundStyle(Color.inkSecondary.opacity(0.76)).allowsHitTesting(false)
                                }
                            }
                            .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 12))
                            .overlay(RoundedRectangle(cornerRadius: 12).stroke(inQuestion ? Color.clayBorder : Color.hairline))
                            .accessibilityLabel("讨论议题")
                        if !desk.excerpts.isEmpty { RoomQuotes(fixed: nil) }
                        if desk.question.unicodeScalars.count > 8000 {
                            Text("议题最多 8000 字").foregroundStyle(Color.statusDanger)
                        }
                    }
                    VStack(spacing: 6) {
                        HStack {
                            Text("成员").font(.headline)
                            Text("\(desk.seats.count) / 4").font(.caption).foregroundStyle(Color.inkSecondary)
                            Spacer()
                            if desk.seats.count < 4 {
                                Button { desk.addSeat() } label: { Label("添加", systemImage: "plus") }
                                    .buttonStyle(.plain).foregroundStyle(Color.clay)
                            }
                        }.padding(.bottom, 4)
                        ForEach(Array(desk.seats.enumerated()), id: \.element.id) { index, seat in
                            seatRow(seat, index)
                        }
                        if desk.people.isEmpty {
                            Text(desk.ready ? "先在助手设置中创建一位助手。" : "正在读取可用的助手和模型…")
                                .font(.callout).foregroundStyle(Color.inkSecondary)
                        } else if desk.models.isEmpty {
                            #if DOGO_ROOM_PREVIEW
                            Text("未发现可用模型。请启动本机 oMLX 并重新打开协作室。").foregroundStyle(Color.statusWarning)
                            #else
                            Text("请先配置可用的 API、订阅或本机模型。").foregroundStyle(Color.statusWarning)
                            #endif
                        } else if desk.mode == .compare && Set(desk.seats.map(\.model)).count == 1 {
                            Text("当前是同一模型独立作答。点成员可以更换模型。")
                                .font(.caption).foregroundStyle(Color.inkSecondary).frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }.padding(24)
            }
            Divider()
            VStack(alignment: .leading, spacing: 12) {
                Text(notice)
                    .font(.callout).foregroundStyle(Color.inkSecondary).fixedSize(horizontal: false, vertical: true)
                Button { Task { await desk.start() } } label: {
                    HStack { Text(desk.starting ? "正在准备…" : "开始协作"); Image(systemName: "arrow.up") }.frame(maxWidth: .infinity)
                }.buttonStyle(RoomPrimary()).disabled(!desk.canStart)
                    .keyboardShortcut(.return, modifiers: [.command])
            }.padding(22)
        }
        .onAppear { inQuestion = true }
    }

    private var notice: String {
        let scope = desk.chat == nil ? "开始时创建会话。" : desk.selected.isEmpty ? "不附带会话历史。" : "附带选中的 \(desk.selected.count) 条正文。"
        #if DOGO_ROOM_PREVIEW
        return scope + "本机 oMLX 将依次作答，共 \(desk.seats.count) 次请求，不调用工具。"
        #else
        return scope + "不调用工具。将向上述模型发起 \(desk.seats.count) 次请求，可能消耗额度。"
        #endif
    }

    private func seatRow(_ seat: RoomSeat, _ i: Int) -> some View {
        Button { desk.focusSeat = i } label: {
            HStack(spacing: 12) {
                RoomArt(index: i).frame(width: 40, height: 40)
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(seat.name).fontWeight(.semibold).lineLimit(1)
                        Text(seat.role(desk.mode, i)).font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                    }
                    Text(desk.available(seat) ? seat.modelName : "请重新选择助手或模型")
                        .font(.callout).foregroundStyle(desk.available(seat) ? Color.inkSecondary : Color.statusDanger)
                        .lineLimit(1).truncationMode(.middle)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.caption.weight(.medium)).foregroundStyle(Color.inkSecondary)
            }.padding(.vertical, 8).padding(.horizontal, 10)
                .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 12))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain).help("调整助手、模型和分工")
        .popover(isPresented: Binding(get: { desk.focusSeat == i }, set: { if !$0 && desk.focusSeat == i { desk.focusSeat = nil } }),
                 arrowEdge: .leading) { RoomSeatEditor(index: i) }
    }
}

private struct RoomSeatEditor: View {
    @EnvironmentObject private var desk: RoomController
    let index: Int
    var body: some View {
        if desk.seats.indices.contains(index) {
            let seat = desk.seats[index]
            VStack(alignment: .leading, spacing: 14) {
                HStack {
                    RoomArt(index: index).frame(width: 35)
                    Text("第 \(index + 1) 席").font(.headline)
                    Spacer()
                    if desk.seats.count > 2 {
                        Button("移除", role: .destructive) {
                            desk.focusSeat = nil
                            desk.seats.remove(at: index)
                        }.buttonStyle(.plain).foregroundStyle(Color.statusDanger)
                    }
                }
                Picker("助手", selection: Binding(get: { seat.agentID }, set: { desk.chooseAgent($0, at: index) })) {
                    ForEach(desk.people) { agent in Text(agent.name).tag(agent.id) }
                }
                Picker("模型", selection: Binding(get: { seat.model }, set: { desk.chooseModel($0, at: index) })) {
                    if !desk.models.contains(where: { $0.id == seat.model }) {
                        Text("请选择可用模型").tag(seat.model)
                    }
                    ForEach(desk.models) { model in Text(model.sourcedName).tag(model.id) }
                }
                if desk.mode != .compare {
                    TextField("分工", text: Binding(get: { seat.perspective }, set: { text in
                        if desk.seats.indices.contains(index) { desk.seats[index].perspective = String(text.unicodeScalars.prefix(160)) }
                    }), prompt: Text(desk.mode.role(index)), axis: .vertical).lineLimit(1...4).textFieldStyle(.roundedBorder)
                }
                Text("模型只用于本次讨论，不修改助手默认值。").font(.caption).foregroundStyle(Color.inkSecondary)
                HStack { Spacer(); Button("完成") { desk.focusSeat = nil }.keyboardShortcut(.defaultAction) }
            }.padding(19).frame(width: 320)
        }
    }
}

struct RoomPrimary: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.system(size: 14, weight: .semibold))
            .foregroundStyle(.white).padding(.horizontal, 14).frame(height: 38)
            .background(Color.clay, in: RoundedRectangle(cornerRadius: 11))
            .opacity(!enabled ? 0.44 : configuration.isPressed ? 0.78 : 1)
    }
}

/// 会话引用一律由人选择。发起后只读展示当时实际共享的文字。
private struct RoomQuotes: View {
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
        .popover(isPresented: $expanded, arrowEdge: fixed == nil ? .leading : .bottom) {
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

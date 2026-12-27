import SwiftUI

struct RoomModeTabs: View {
    @EnvironmentObject private var desk: RoomController
    var body: some View {
        HStack(spacing: 25) {
            ForEach(RoomMode.allCases, id: \.self) { mode in
                let active = mode == desk.mode
                Button { desk.mode = mode } label: {
                    HStack(spacing: 7) {
                        Image(systemName: mode.symbol).foregroundStyle(active ? Color.clay : .inkSecondary)
                        Text(mode.title).fontWeight(active ? .semibold : .regular)
                    }
                    .foregroundStyle(active ? Color.ink : .inkSecondary)
                    .frame(height: 56).contentShape(Rectangle())
                    .overlay(alignment: .bottom) {
                        if active { Rectangle().fill(Color.clay).frame(height: 2) }
                    }
                }
                .buttonStyle(PressFeedback()).help(mode.detail)
                .accessibilityAddTraits(active ? .isSelected : [])
            }
        }
    }
}

/// 发起前，流程节点和列表打开同一个席位编辑器。发起后，二者都定位到该席的发言。
struct RoomEditor: View {
    @EnvironmentObject private var desk: RoomController
    @LocalState private var editing: RoomSeat?
    @LocalState private var hovered: Int?
    @FocusState private var inQuestion: Bool
    private var mode: RoomMode { desk.room?.mode ?? desk.mode }
    private var members: [RoomSeat] { desk.room?.members ?? desk.seats }
    private var order: [Int] { desk.room?.order ?? Array(members.indices) }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                topic
                if !members.isEmpty {
                    RoomFlow(hovered: $hovered, select: select)
                }
                roster
                if desk.room == nil { startBar }
            }
            .frame(maxWidth: 740)
            .padding(.horizontal, 26).padding(.vertical, 24)
            .frame(maxWidth: .infinity)
        }
        .background(Color.surfaceMuted)
        .sheet(item: $editing) { seat in
            let index = desk.seats.firstIndex { $0.id == seat.id }
            RoomSeatEditor(member: seat, position: index ?? desk.seats.count)
                .environmentObject(desk)
        }
        .onAppear { inQuestion = desk.room == nil }
    }

    private func select(_ i: Int) {
        guard let room = desk.room else { editing = desk.seats[i]; return }
        desk.focusSeat = desk.focusSeat == i ? nil : i
        desk.target = room.anonymous ? nil : desk.focusSeat
    }

    private var topic: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Rectangle().fill(Color.clay).frame(width: 18, height: 2)
                Text("本次议题").tracking(1.2)
                Spacer()
                if let room = desk.room {
                    Label(mode.title, systemImage: mode.symbol)
                    Text("第 \(room.rounds.count) 轮")
                } else if desk.question.isEmpty {
                    if !desk.store.draft.isEmpty {
                        Button("带入草稿") { desk.question = desk.store.draft }
                            .help("只带入会话输入框里的文字，不包含附件")
                    }
                    Button {
                        switch mode {
                        case .discuss: desk.question = "长对话里，怎样保留有价值的分支，又不打断主线？"
                        case .compare: desk.question = "给会话分支功能写一句介绍，让第一次使用的人也能理解。"
                        case .relay: desk.question = "给 DogO 的会话分支写一段更新说明，重点讲清楚如何另开话题又不打断主线。限 100 字。"
                        }
                        inQuestion = true
                    } label: { Label("试个问题", systemImage: "shuffle") }
                        .foregroundStyle(Color.clay)
                }
            }
            .buttonStyle(.plain).font(.system(size: 12, weight: .medium))
            .foregroundStyle(Color.inkSecondary).frame(height: 22)
            if let room = desk.room {
                Text(verbatim: room.question).textSelection(.enabled).lineLimit(4)
                    .font(.custom("Songti SC", size: 20)).lineSpacing(5)
                    .fixedSize(horizontal: false, vertical: true)
                    .help("在讨论记录中查看完整议题")
            } else {
                TextEditor(text: $desk.question)
                    .scrollContentBackground(.hidden).focused($inQuestion)
                    .frame(height: 77).padding(.horizontal, -5)
                    .overlay(alignment: .topLeading) {
                        if desk.question.isEmpty {
                            Text(mode == .relay ? "写下起草内容和审稿要求…" : "这次想讨论什么？")
                                .foregroundStyle(Color.inkSecondary).allowsHitTesting(false)
                        }
                    }
                    .font(.custom("Songti SC", size: 22)).lineSpacing(5)
                    .accessibilityLabel("讨论议题")
                if desk.question.unicodeScalars.count > 8000 {
                    Text("议题最多 8000 字").foregroundStyle(Color.statusDanger)
                }
            }
        }
        .padding(.horizontal, 23).padding(.vertical, 18)
        .background(Color.paper)
        .overlay(Rectangle().strokeBorder(inQuestion ? Color.clayBorder : .hairline))
        .background {
            Rectangle().fill(Color.paper).overlay(Rectangle().strokeBorder(Color.hairline)).offset(x: 3, y: 4)
        }
        .shadow(color: .black.opacity(0.035), radius: 6, y: 4)
        .padding(.bottom, 4)
    }

    private var roster: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 9) {
                Text("成员与分工").font(.system(size: 14, weight: .semibold))
                Text("\(members.count) 位成员").font(.callout).foregroundStyle(Color.inkSecondary)
                Spacer()
                if desk.room == nil {
                    Button { Task { await desk.connect() } } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .buttonStyle(ToolbarIconStyle()).help("刷新成员和模型")
                    .accessibilityLabel("刷新成员").disabled(desk.connecting)
                    if members.count < 4 {
                        Button { editing = desk.suggestedSeat() } label: {
                            Label("添加成员", systemImage: "plus")
                        }.disabled(desk.people.isEmpty || desk.connecting)
                    }
                } else {
                    Button { desk.page = .compare } label: {
                        Label("并排对照", systemImage: "rectangle.split.2x1")
                    }
                }
            }.frame(minHeight: 30).padding(.bottom, 4)
            ForEach(order, id: \.self) { i in
                memberRow(i)
                Divider()
            }
            if desk.room == nil {
                setupHint.font(.callout).padding(.top, 8)
            } else {
                Text(desk.focusSeat == nil ? "点成员查看发言" : "再次点选可查看全体发言")
                    .font(.callout).foregroundStyle(Color.inkSecondary).padding(.top, 12)
            }
        }
    }

    private func memberRow(_ i: Int) -> some View {
        let member = members[i]
        let anonymous = desk.room?.anonymous == true
        let name = desk.room?.displayName(i) ?? member.name
        let role = member.role(mode, i)
        let state = desk.room?.rounds.reversed().lazy.compactMap { turn in
            turn.answers.first { $0.seat == i }?.state
        }.first
        let unavailable = desk.room == nil && !desk.available(member)
        let active = desk.focusSeat == i || hovered == i || state == .running
        return Button { select(i) } label: {
            HStack(spacing: 12) {
                Text(anonymous ? (desk.room?.letter(i) ?? "") : "0\(i + 1)")
                    .font(.system(size: 11, design: .monospaced)).foregroundStyle(Color.inkSecondary)
                    .frame(width: 19)
                RoomSeal(index: i, size: 34, mask: anonymous ? desk.room?.letter(i) : nil)
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 12) {
                        Text(name).font(.system(size: 14, weight: .semibold))
                            .frame(minWidth: 90, maxWidth: .infinity, alignment: .leading)
                        Text(role).frame(minWidth: 88, maxWidth: .infinity, alignment: .leading)
                        modelLabel(member, unavailable: unavailable).frame(minWidth: 120, alignment: .trailing)
                    }.lineLimit(1)
                    VStack(alignment: .leading, spacing: 4) {
                        HStack {
                            Text(name).fontWeight(.semibold).layoutPriority(1)
                            Text(role).font(.callout).foregroundStyle(Color.inkSecondary)
                        }
                        if !anonymous { modelLabel(member, unavailable: unavailable) }
                    }.lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                }
                if let state {
                    Text(state.label).font(.callout).foregroundStyle(state.tint).fixedSize()
                } else {
                    Image(systemName: "chevron.right").font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }
            .padding(.horizontal, 5).frame(minHeight: 57)
            .background(active ? Color.mist : Color.clear).contentShape(Rectangle())
        }
        .buttonStyle(PressFeedback())
        .onHover { hovered = $0 ? i : nil }
        .help(anonymous ? name : "\(name) · \(member.modelName)\n\(role)")
    }

    @ViewBuilder private func modelLabel(_ member: RoomSeat, unavailable: Bool) -> some View {
        if desk.room?.anonymous != true {
            Label(unavailable ? "请重新选择助手或模型" : member.modelName,
                  systemImage: member.model.hasPrefix("omlx/") ? "desktopcomputer" : "cloud")
                .font(.callout).foregroundStyle(unavailable ? Color.statusDanger : .inkSecondary)
                .truncationMode(.middle)
        }
    }

    @ViewBuilder private var setupHint: some View {
        if desk.people.isEmpty {
            Text(desk.ready ? "先在助手设置中创建一位助手。" : "正在读取可用的助手和模型…")
                .foregroundStyle(Color.inkSecondary)
        } else if desk.models.isEmpty {
            #if DOGO_ROOM_PREVIEW
            Text("未发现可用模型。请启动本机 oMLX 并重新打开协作室。").foregroundStyle(Color.statusWarning)
            #else
            Text("请先配置可用的 API、订阅或本机模型。").foregroundStyle(Color.statusWarning)
            #endif
        } else if mode == .compare && Set(members.map(\.model)).count == 1 {
            Text("当前是同一模型独立作答。点成员可以更换模型。").foregroundStyle(Color.inkSecondary)
        }
    }

    private var startBar: some View {
        HStack(spacing: 14) {
            if !desk.excerpts.isEmpty { RoomQuotes(fixed: nil) }
            Spacer(minLength: 0)
            Text(notice).font(.caption).foregroundStyle(Color.inkSecondary)
                .multilineTextAlignment(.trailing).fixedSize(horizontal: false, vertical: true)
            Button { Task { await desk.start() } } label: {
                HStack(spacing: 10) {
                    Text(desk.starting ? "正在准备…" : "开始协作")
                    Image(systemName: "arrow.right")
                }
            }
            .buttonStyle(RoomPrimary()).disabled(!desk.canStart)
            .keyboardShortcut(.return, modifiers: .command)
        }
    }

    private var notice: String {
        let scope = desk.chat == nil ? "开始时创建会话。" : desk.selected.isEmpty ? "不附带会话历史。" : "附带选中的 \(desk.selected.count) 条正文。"
        #if DOGO_ROOM_PREVIEW
        return scope + "本机 oMLX 将依次作答，共 \(members.count) 次请求，不调用工具。"
        #else
        return scope + "不调用工具。将发起 \(members.count) 次请求，可能消耗额度。"
        #endif
    }
}

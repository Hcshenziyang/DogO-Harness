import SwiftUI

/// 桌面和成员插画均随插件离线打包，草稿和讨论共用同一套席位。
struct RoomArt: View {
    let index: Int
    private static let images: [NSImage?] = (0...4).map { i in
        Bundle.main.url(forResource: i == 4 ? "table" : "seat-\(i)", withExtension: "svg", subdirectory: "Collaboration")
            .flatMap { NSImage(contentsOf: $0) }
    }
    var body: some View {
        if let image = Self.images[index] {
            Image(nsImage: image).resizable().interpolation(.high).scaledToFit().accessibilityHidden(true)
        } else if index == 4 {
            Capsule().fill(Color.orange.opacity(0.2))
        } else {
            Image(systemName: "person.crop.circle.fill").resizable().scaledToFit().foregroundStyle(Color.clay)
        }
    }
}

extension RoomState {
    var tint: Color {
        switch self {
        case .done: .statusSuccess
        case .running: .clay
        case .failed: .statusDanger
        case .stopped, .blocked, .waiting: .inkSecondary
        }
    }
}

struct RoomTable: View {
    @EnvironmentObject private var desk: RoomController
    private var members: [RoomSeat] { desk.room?.members ?? desk.seats }
    private var mode: RoomMode { desk.room?.mode ?? desk.mode }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Label(mode.title, systemImage: mode.symbol)
                    .font(.system(size: 17, weight: .semibold))
                Text("\(members.count) 位成员").font(.callout).foregroundStyle(Color.inkSecondary)
                Spacer()
                if let room = desk.room {
                    Text("\(room.rounds.count) 轮").font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }.padding(.horizontal, 28).padding(.top, 23)
            Spacer(minLength: 0)
            GeometryReader { geometry in
                let w = min(geometry.size.width, geometry.size.height * 1.28, 800)
                let h = w / 1.28
                ZStack {
                    RoomArt(index: 4)
                        .frame(width: w * 0.78)
                        .shadow(color: .black.opacity(0.07), radius: 15, y: 9)
                    note(width: w)
                    ForEach(members.indices, id: \.self) { slot in
                        let i = desk.room?.order[slot] ?? slot
                        let point = position(slot, count: members.count)
                        let last = desk.room?.rounds.reversed().compactMap { $0.answers.first { $0.seat == i } }.first
                        RoomCharacter(index: i, member: members[i], role: members[i].role(mode, i),
                                      mask: desk.room?.anonymous == true ? desk.room?.letter(i) : nil,
                                      state: last?.state, width: w, active: desk.focusSeat == i) {
                            if desk.room?.anonymous == false { desk.target = desk.focusSeat == i ? nil : i }
                            desk.focusSeat = desk.focusSeat == i ? nil : i
                        }
                        .position(x: w * point.x, y: h * point.y)
                    }
                }
                .frame(width: w, height: h)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .motion(.panel, value: members.count)
            }
            Spacer(minLength: 0)
            HStack(spacing: 7) {
                if desk.room == nil {
                    Image(systemName: "hand.point.up.left")
                    Text("点成员调整分工与模型")
                    Spacer()
                    Button("试个问题") {
                        desk.question = "我想把多助手协作做得更自然。怎样让人一眼看出分歧，又能随时接手？请给出一个具体交互方案。"
                    }.disabled(!desk.question.isEmpty).foregroundStyle(Color.clay)
                } else {
                    Image(systemName: "text.bubble")
                    Text(desk.room?.anonymous == true ? "点字母查看对应方案" :
                            desk.focusSeat == nil ? "点成员查看发言或单独追问" : "再次点此成员，回到全体讨论")
                    Spacer()
                    Button {
                        desk.page = .compare
                    } label: { Label("并排看回答", systemImage: "rectangle.split.2x1") }.foregroundStyle(Color.clay)
                }
            }
            .buttonStyle(.plain).font(.callout).foregroundStyle(Color.inkSecondary)
            .padding(.horizontal, 28).padding(.bottom, 23)
        }
        .background(Color.surfaceMuted)
    }

    private func position(_ i: Int, count: Int) -> CGPoint {
        if count == 2 { return CGPoint(x: i == 0 ? 0.135 : 0.865, y: 0.49) }
        switch i {
        case 0: return CGPoint(x: 0.50, y: 0.155)
        case 1: return CGPoint(x: 0.135, y: count == 3 ? 0.55 : 0.5)
        case 2: return CGPoint(x: 0.865, y: count == 3 ? 0.55 : 0.5)
        default: return CGPoint(x: 0.50, y: 0.836)
        }
    }

    private func note(width w: CGFloat) -> some View {
        let entered = desk.room?.question ?? desk.question.trimmingCharacters(in: .whitespacesAndNewlines)
        let title = entered.isEmpty ? "今天，想和大家\n聊点什么？" : entered
        return ZStack(alignment: .top) {
            RoundedRectangle(cornerRadius: 5).fill(Color(red: 1, green: 0.974, blue: 0.90))
                .rotationEffect(.degrees(3.3))
            RoundedRectangle(cornerRadius: 5).fill(Color(red: 1, green: 0.992, blue: 0.961))
            VStack(spacing: max(6, w * 0.013)) {
                Text(desk.room == nil ? "本次议题" : desk.busy ? "讨论中" : "议题")
                    .font(.system(size: max(11, w * 0.018), weight: .medium)).tracking(1.5)
                    .foregroundStyle(Color(red: 0.55, green: 0.4, blue: 0.27))
                Text(verbatim: title).font(.system(size: min(22, w * 0.033), weight: .semibold))
                    .lineSpacing(3).multilineTextAlignment(.center).lineLimit(3).minimumScaleFactor(0.8)
                    .foregroundStyle(Color(red: 0.19, green: 0.15, blue: 0.11))
                Capsule().fill(Color(red: 0.79, green: 0.32, blue: 0.16))
                    .frame(width: 57, height: 2).rotationEffect(.degrees(-2))
            }.padding(14).frame(maxWidth: .infinity, maxHeight: .infinity)
            Rectangle().fill(Color(red: 0.97, green: 0.86, blue: 0.61).opacity(0.74))
                .frame(width: w * 0.13, height: 15).rotationEffect(.degrees(-4)).offset(y: -7)
        }
        .frame(width: w * 0.418, height: w * 0.249)
        .shadow(color: .brown.opacity(0.12), radius: 5, y: 5)
        .rotationEffect(.degrees(-2))
        .help(title)
    }
}

private struct RoomCharacter: View {
    let index: Int, member: RoomSeat, role: String, mask: String?, state: RoomState?, width: CGFloat, active: Bool
    let action: () -> Void
    @LocalState private var hovered = false

    var body: some View {
        Button(action: action) {
            VStack(spacing: 4) {
                Group {
                    if let mask {
                        Text(mask).font(.system(size: 26, weight: .bold, design: .rounded))
                            .foregroundStyle(Color.clay).frame(width: 64, height: 64).background(Color.surface, in: Circle())
                    } else { RoomArt(index: index).frame(width: min(104, width * 0.148)) }
                }
                    .shadow(color: .black.opacity(0.08), radius: 3, y: 3)
                    .offset(y: hovered || active ? -4 : 0)
                HStack(spacing: 5) {
                    if let state { Circle().fill(state.tint).frame(width: 6, height: 6) }
                    Text(mask.map { "方案 " + $0 } ?? member.name).font(.system(size: 13, weight: .semibold))
                        .lineLimit(1).truncationMode(.middle)
                }
                .padding(.horizontal, 10).padding(.vertical, 5)
                .background(Color.surface, in: Capsule())
                .overlay(Capsule().stroke(active ? Color.clay : Color.hairline, lineWidth: active ? 1.5 : 0.5))
                .shadow(color: .black.opacity(0.05), radius: 5, y: 3)
                Text(state.flatMap { $0.busy ? $0.label : nil } ?? role)
                    .font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                    .padding(.horizontal, 6).background(Color.surfaceMuted.opacity(0.91), in: Capsule())
            }
            .frame(width: width * 0.24)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).onHover { hovered = $0 }.motion(.hover, value: hovered)
        .accessibilityLabel(mask.map { "查看方案 " + $0 } ?? "\(member.name)，\(role)，\(member.modelName)")
        .help(mask.map { "查看方案 " + $0 } ?? "\(member.name) · \(member.modelName)\n\(role)")
    }
}

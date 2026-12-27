import SwiftUI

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

/// 标识与席位对应。匿名阶段只画随机排序后的字母，避免颜色和纹样暴露作者。
struct RoomSeal: View {
    let index: Int
    let size: CGFloat
    var mask: String?
    static func tint(_ i: Int) -> Color {
        [Color(red: 0.69, green: 0.32, blue: 0.18), Color(red: 0.22, green: 0.38, blue: 0.47),
         Color(red: 0.33, green: 0.47, blue: 0.37), Color(red: 0.44, green: 0.38, blue: 0.60)][i]
    }

    var body: some View {
        Group {
            if let mask {
                Text(mask).font(.system(size: size * 0.46, weight: .medium, design: .monospaced))
                    .frame(width: size, height: size).background(Color.mist, in: Circle())
            } else {
                Canvas { ctx, rect in
                    ctx.scaleBy(x: rect.width / 100, y: rect.height / 100)
                    ctx.fill(Path(ellipseIn: CGRect(x: 0, y: 0, width: 100, height: 100)),
                             with: .color(Self.tint(index)))
                    ctx.clip(to: Path(ellipseIn: CGRect(x: 12, y: 12, width: 76, height: 76)))
                    ctx.translateBy(x: 50, y: 50)
                    for j in 0..<20 {
                        let d = CGFloat(j)
                        var path = Path()
                        switch index {
                        case 0:
                            ctx.rotate(by: .degrees(18))
                            path.addEllipse(in: CGRect(x: -13, y: -39, width: 26, height: 52))
                        case 1:
                            let y = d * 4 - 38
                            path.move(to: CGPoint(x: -45, y: y + 14))
                            path.addCurve(to: CGPoint(x: 45, y: y - 14),
                                          control1: CGPoint(x: -16, y: y - 40 + d * 1.4),
                                          control2: CGPoint(x: 16, y: y + 17 + d * 1.4))
                        case 2:
                            ctx.rotate(by: .degrees(5))
                            path.addRoundedRect(in: CGRect(x: -27+d, y: -27+d, width: 54-2*d, height: 54-2*d),
                                                cornerSize: CGSize(width: 9, height: 9))
                        default:
                            ctx.rotate(by: .degrees(7))
                            path.addEllipse(in: CGRect(x: -6-d, y: -35, width: 12+2*d, height: 70))
                        }
                        ctx.stroke(path, with: .color(.white.opacity(0.88)), lineWidth: 1.5)
                    }
                }.frame(width: size, height: size)
            }
        }.accessibilityHidden(true)
    }
}

/// 图只描述首轮依赖。后续的单独追问、全体追问及手动综合不重复首轮接力。
struct RoomFlow: View {
    @EnvironmentObject private var desk: RoomController
    @Binding var hovered: Int?
    let select: (Int) -> Void
    @LocalState private var expanded = true
    private var mode: RoomMode { desk.room?.mode ?? desk.mode }
    private var members: [RoomSeat] { desk.room?.members ?? desk.seats }
    private var order: [Int] { desk.room?.order ?? Array(members.indices) }
    private var answers: [RoomAnswer] { desk.room?.rounds.first?.answers ?? [] }
    private var complete: Bool { !answers.isEmpty && answers.allSatisfy { $0.state == .done } }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Button { expanded.toggle() } label: {
                    HStack(spacing: 6) {
                        Text((desk.room?.rounds.count ?? 0) > 1 ? "首轮流程" : "协作流程")
                            .font(.system(size: 14, weight: .semibold))
                        Image(systemName: expanded ? "chevron.down" : "chevron.right")
                            .font(.caption2.weight(.medium)).foregroundStyle(Color.inkSecondary)
                    }
                }.buttonStyle(PressFeedback()).fixedSize()
                Spacer(minLength: 0)
                Text(summary).font(.callout).foregroundStyle(complete ? Color.statusSuccess : .inkSecondary)
                    .lineLimit(2).multilineTextAlignment(.trailing)
            }
            if expanded {
                GeometryReader { geo in
                    if mode == .relay {
                        chain(width: geo.size.width)
                    } else {
                        parallel(width: geo.size.width)
                    }
                }
                .frame(height: mode == .relay ? 96 : CGFloat(order.count) * 65 - 10)
                .padding(.horizontal, 10).padding(.vertical, mode == .relay ? 14 : 20)
                .background {
                    Canvas { ctx, size in
                        var dots = Path()
                        for x in stride(from: CGFloat(6), to: size.width, by: 13) {
                            for y in stride(from: CGFloat(6), to: size.height, by: 13) {
                                dots.addEllipse(in: CGRect(x: x, y: y, width: 1.5, height: 1.5))
                            }
                        }
                        ctx.fill(dots, with: .color(Color.ink.opacity(0.13)))
                    }.background(Color.paper.opacity(0.6))
                }
                .overlay(alignment: .top) { Divider() }
                .overlay(alignment: .bottom) { Divider() }
            }
        }
        .motion(.disclosure, value: expanded)
    }

    private var summary: String {
        guard let room = desk.room else {
            if mode == .discuss && desk.freeDiscussion { return "被 @ 的成员接话，最后由主持人综合" }
            switch mode {
            case .relay: return "按顺序传递上一稿"
            case .discuss: return "分别发言，可请首席综合"
            case .compare: return "同题独立作答，匿名对照"
            }
        }
        if complete {
            return mode == .relay ? "已完成 \(order.count - 1) 次审稿" : "\(order.count) 份回答已提交"
        }
        if let failed = answers.first(where: { $0.state == .failed || $0.state == .stopped }) {
            return room.displayName(failed.seat) + " · " + failed.state.label
        }
        if mode == .relay, let active = answers.first(where: { $0.state == .running }) {
            return room.displayName(active.seat) + (active.seat == 0 ? " 正在起草" : " 正在审稿")
        }
        return "已完成 \(answers.filter { $0.state == .done }.count) / \(order.count)"
    }

    private func endpoint(_ title: String, symbol: String, delivered: Bool = false) -> some View {
        VStack(spacing: 6) {
            Image(systemName: symbol).font(.system(size: 21, weight: .light))
            Text(title).font(.caption)
        }.foregroundStyle(delivered ? Color.statusSuccess : .inkSecondary).fixedSize()
    }

    private func chain(width: CGFloat) -> some View {
        let count = order.count
        let ports = width >= CGFloat(count * 118 + 90)
        let available = width - (ports ? 86 : 0)
        let gap = ports ? count + 1 : count - 1
        let card = min(151, max(56, (available - CGFloat(gap) * 32) / CGFloat(count)))
        return HStack(spacing: 0) {
            if ports {
                endpoint("议题", symbol: "doc.text")
                arrow(to: 0)
            }
            ForEach(order, id: \.self) { i in
                if i > 0 { arrow(to: i) }
                node(i, width: card, stacked: card < 122)
            }
            if ports {
                arrow(to: count)
                endpoint("定稿", symbol: "checkmark.rectangle.portrait", delivered: complete)
            }
        }.frame(width: width, height: 96)
    }

    private func arrow(to i: Int) -> some View {
        let next = answers.indices.contains(i) ? answers[i].state : nil
        let color: Color = complete || next == .done ? .statusSuccess : next == .running ? .clay : .inkSecondary
        return GeometryReader { geo in
            Canvas { ctx, size in
                var path = Path()
                let x = size.width - 5, y = size.height / 2
                path.move(to: CGPoint(x: 5, y: y))
                path.addLine(to: CGPoint(x: x, y: y))
                path.addArrow(at: CGPoint(x: x, y: y))
                ctx.stroke(path, with: .color(color), lineWidth: 1)
            }
            if i > 0 && i < order.count && geo.size.width >= 29 {
                Text(["初稿", "二稿", "三稿"][i-1])
                    .font(.caption).foregroundStyle(color).fixedSize()
                    .position(x: geo.size.width / 2, y: geo.size.height / 2 - 15)
            }
        }.frame(minWidth: 18)
    }

    private func parallel(width: CGFloat) -> some View {
        let card = min(184, width * 0.43)
        let free = desk.room?.freeDiscussion ?? (desk.room == nil && desk.freeDiscussion)
        let labels = mode == .compare ? "匿名对照" : free ? "按需接话" : "按需综合"
        return HStack(spacing: 6) {
            endpoint("议题", symbol: "doc.text").frame(width: 42)
            fan(incoming: true)
            VStack(spacing: 10) {
                ForEach(order, id: \.self) { i in node(i, width: card, stacked: false) }
            }
            fan(incoming: false)
            endpoint(labels, symbol: mode == .compare ? "rectangle.split.2x1" : "arrow.triangle.merge",
                     delivered: mode == .compare && complete).frame(width: 52)
        }.frame(width: width)
    }

    private func fan(incoming: Bool) -> some View {
        Canvas { ctx, size in
            let x = size.width * (incoming ? 0.32 : 0.68)
            let y = size.height / 2
            let tip = size.width - 1
            var trunk = Path()
            trunk.move(to: CGPoint(x: x, y: 27.5))
            trunk.addLine(to: CGPoint(x: x, y: size.height - 27.5))
            trunk.move(to: CGPoint(x: x, y: y))
            trunk.addLine(to: CGPoint(x: incoming ? 0 : tip, y: y))
            if !incoming { trunk.addArrow(at: CGPoint(x: tip, y: y)) }
            ctx.stroke(trunk, with: .color(complete ? .statusSuccess : .inkSecondary), lineWidth: 1)
            for (slot, i) in order.enumerated() {
                let cy = 27.5 + CGFloat(slot) * 65
                let state = answers.indices.contains(i) ? answers[i].state : nil
                var leg = Path()
                leg.move(to: CGPoint(x: x, y: cy))
                leg.addLine(to: CGPoint(x: incoming ? tip : 0, y: cy))
                if incoming { leg.addArrow(at: CGPoint(x: tip, y: cy)) }
                let color: Color = state == .done ? .statusSuccess : state == .running && incoming ? .clay : .inkSecondary
                ctx.stroke(leg, with: .color(color), lineWidth: 1)
            }
        }
    }

    private func node(_ i: Int, width: CGFloat, stacked: Bool) -> some View {
        let mask = desk.room?.anonymous == true ? desk.room?.letter(i) : nil
        let name = desk.room?.displayName(i) ?? members[i].name
        let state = answers.indices.contains(i) ? answers[i].state : nil
        let selected = desk.reading.highlight
        let active = (selected != nil && answers.indices.contains(i) && answers[i].id == selected) || hovered == i || state == .running
        let tint: Color = mask == nil ? RoomSeal.tint(i) : .inkSecondary
        let layout = stacked ? AnyLayout(VStackLayout(spacing: 4)) : AnyLayout(HStackLayout(spacing: 9))
        let shape = RoundedRectangle(cornerRadius: 10)
        return Button { select(i) } label: {
            layout {
                RoomSeal(index: i, size: stacked ? 24 : mode == .relay ? 32 : 28, mask: mask)
                VStack(alignment: stacked ? .center : .leading, spacing: 3) {
                    Text(mode == .relay && i > 0 ? (order.count == 2 ? "审稿" : ["一审", "二审", "三审"][i-1]) : members[i].role(mode, i))
                        .font(.system(size: 13, weight: .semibold)).lineLimit(1)
                    Text(name).font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                }
            }
            .padding(.horizontal, stacked ? 4 : 11)
            .frame(width: width, height: stacked ? 88 : mode == .relay ? 68 : 55, alignment: stacked ? .center : .leading)
            .background(Color.paper, in: shape)
            .background(shape.fill(.black.opacity(0.06)).shadow(radius: 3, y: 2))
            .overlay(shape.strokeBorder(active ? tint : Color.ink.opacity(0.18), lineWidth: active ? 1.5 : 0.8))
            .overlay(alignment: .topTrailing) {
                if let state {
                    indicator(state).background(Color.paper, in: Circle()).offset(x: 5, y: -5)
                }
            }
            .contentShape(shape)
        }
        .buttonStyle(PressFeedback()).onHover { hovered = $0 ? i : nil }
        .help(mask == nil ? "\(name) · \(members[i].role(mode, i))\n\(members[i].modelName)" : name)
        .accessibilityValue(state?.label ?? "")
    }

    @ViewBuilder private func indicator(_ state: RoomState) -> some View {
        switch state {
        case .running: ProgressView().controlSize(.small)
        case .done: Image(systemName: "checkmark.circle.fill").foregroundStyle(state.tint)
        case .failed: Image(systemName: "exclamationmark.circle.fill").foregroundStyle(state.tint)
        case .stopped: Image(systemName: "stop.circle.fill").foregroundStyle(state.tint)
        case .waiting, .blocked: Image(systemName: "clock").foregroundStyle(state.tint)
        }
    }
}

private extension Path {
    mutating func addArrow(at tip: CGPoint) {
        move(to: CGPoint(x: tip.x - 4, y: tip.y - 4))
        addLine(to: tip)
        addLine(to: CGPoint(x: tip.x - 4, y: tip.y + 4))
    }
}

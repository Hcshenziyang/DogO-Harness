import SwiftUI

/// 按真实依赖分层；同层的成员可以并行。编辑阶段与运行阶段共用同一张图。
struct ProjectFlow: View {
    struct Item: Identifiable {
        let id: Int
        let seat: Int
        let title: String
        let detail: String
        let deps: [Int]
        let status: RoomState
        var masked = false
    }

    let items: [Item]
    var selection: Int?
    let select: (Int) -> Void

    private var levels: [[Item]] {
        var depth = [Int:Int]()
        for item in items {
            depth[item.id] = (item.deps.compactMap { depth[$0] }.max() ?? -1) + 1
        }
        return (0..<(1 + (depth.values.max() ?? -1))).map { level in
            items.filter { depth[$0.id] == level }
        }
    }

    var body: some View {
        let layers = levels
        GeometryReader { box in
            let frames = layout(layers, width: box.size.width)
            ZStack(alignment: .topLeading) {
                Canvas { context, size in
                    var dots = Path()
                    for x in stride(from: 6.0, to: size.width, by: 13) {
                        for y in stride(from: 6.0, to: size.height, by: 13) {
                            dots.addEllipse(in: CGRect(x: x, y: y, width: 1.45, height: 1.45))
                        }
                    }
                    context.fill(dots, with: .color(Color.ink.opacity(0.105)))
                    for item in items {
                        guard let rect = frames[item.id] else { continue }
                        for parent in item.deps {
                            guard let from = frames[parent] else { continue }
                            let mid = from.maxY + 14
                            var path = Path()
                            path.move(to: CGPoint(x: from.midX, y: from.maxY))
                            path.addLine(to: CGPoint(x: from.midX, y: mid))
                            if rect.minY - from.maxY > 40 {
                                let edge = from.midX < size.width / 2 ? 5.0 : size.width - 5
                                path.addLine(to: CGPoint(x: edge, y: mid))
                                path.addLine(to: CGPoint(x: edge, y: rect.minY - 14))
                            }
                            path.addLine(to: CGPoint(x: rect.midX, y: rect.minY - 14))
                            path.addLine(to: CGPoint(x: rect.midX, y: rect.minY - 1))
                            path.move(to: CGPoint(x: rect.midX - 3, y: rect.minY - 5))
                            path.addLine(to: CGPoint(x: rect.midX, y: rect.minY - 1))
                            path.addLine(to: CGPoint(x: rect.midX + 3, y: rect.minY - 5))
                            let done = items.first { $0.id == parent }?.status == .done
                            context.stroke(path, with: .color(done ? Color.statusSuccess : Color.inkSecondary.opacity(0.64)),
                                           style: StrokeStyle(lineWidth: 1.1, lineCap: .round, lineJoin: .round))
                        }
                    }
                }
                ForEach(items) { item in
                    if let rect = frames[item.id] {
                        Button { select(item.id) } label: { cell(item, width: rect.width) }
                            .buttonStyle(PressFeedback())
                            .accessibilityLabel("\(item.title)，\(item.detail)")
                            .position(x: rect.midX, y: rect.midY)
                    }
                }
            }
        }
        .frame(height: CGFloat(layers.count) * 82 + 2)
        .background(Color.paper.opacity(0.65))
        .overlay(alignment: .top) { Divider() }
        .overlay(alignment: .bottom) { Divider() }
    }

    private func layout(_ layers: [[Item]], width: CGFloat) -> [Int:CGRect] {
        var result = [Int:CGRect]()
        for (index, layer) in layers.enumerated() {
            let count = CGFloat(layer.count)
            let w = max(1, min(198, (width - 24 - (count - 1) * 8) / count))
            let start = (width - w * count - (count - 1) * 8) / 2
            for (i, item) in layer.enumerated() {
                result[item.id] = CGRect(x: start + CGFloat(i) * (w + 8), y: 15 + CGFloat(index) * 82, width: w, height: 54)
            }
        }
        return result
    }

    private func cell(_ item: Item, width: CGFloat) -> some View {
        let active = selection == item.id
        return HStack(spacing: 8) {
            if width >= 128 {
                RoomSeal(index: item.seat, size: 25, mask: item.masked ? "?" : nil)
            }
            VStack(alignment: width >= 128 ? .leading : .center, spacing: 4) {
                Text(item.title).font(.callout.weight(.medium))
                Text(item.detail).font(.caption).foregroundStyle(item.status.tint)
            }.lineLimit(1)
            if width >= 165 && item.status == .done {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(Color.statusSuccess)
            }
        }
        .padding(.horizontal, 5).frame(width: width, height: 54)
        .background(active ? Color.claySoft : Color.surface, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(active ? Color.clay : Color.hairline, lineWidth: active ? 1.5 : 1))
        .help(item.title + " · " + item.detail)
    }
}

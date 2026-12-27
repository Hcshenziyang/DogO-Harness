import SwiftUI

/// 每个点对应一个实际可发送的档位。没有选中值时保留空轨道，拖动结束后才保存选择。
struct EffortSlider: View {
    let scale: EffortScale
    let select: (String) -> Void
    @GestureState private var preview: String?
    @LocalState private var hover: String?

    private let blue = Color(red: 0, green: 0.53, blue: 1)
    private let inset: CGFloat = 16
    private var current: String? { preview ?? scale.selected }

    var body: some View {
        GeometryReader { geometry in
            let width = geometry.size.width
            let span = max(1, width - 2 * inset)
            let step = span / CGFloat(max(1, scale.values.count - 1))
            let index = current.flatMap { scale.values.firstIndex(of: $0) }
            let center = scale.values.count == 1 ? width / 2 : inset

            ZStack(alignment: .topLeading) {
                Capsule()
                    .fill(Color.primary.opacity(0.08))
                    .overlay(Capsule().strokeBorder(Color.primary.opacity(0.055), lineWidth: 0.5))
                    .frame(width: width, height: 24)
                    .offset(y: 2)
                if let index {
                    Capsule().fill(blue)
                        .frame(width: width, height: 24)
                        .mask(alignment: .leading) {
                            Rectangle().frame(width: center + CGFloat(index) * step)
                        }
                        .offset(y: 2)
                }
                ForEach(Array(scale.values.enumerated()), id: \.offset) { offset, level in
                    let x = center + CGFloat(offset) * step
                    let size: CGFloat = hover == level ? 7 : 4
                    let labelWidth = min(step, level.count > 4 ? 46 : 32)
                    let labelX = min(width - labelWidth / 2, max(labelWidth / 2, x))
                    Circle()
                        .fill(offset < (index ?? 0) ? Color.white.opacity(0.5) : Color.secondary.opacity(0.5))
                        .frame(width: size, height: size)
                        .position(x: x, y: 14)
                        .motion(.hover, value: hover)
                    Text(effortName(level))
                        .font(.system(size: 11, weight: index == offset ? .semibold : .regular))
                        .foregroundStyle(index == offset ? blue : hover == level ? Color.primary : Color.secondary)
                        .lineLimit(1).minimumScaleFactor(0.78)
                        .frame(width: labelWidth)
                        .position(x: labelX, y: 40)
                }
                if let index {
                    Circle().fill(.white)
                        .overlay(Circle().strokeBorder(Color.black.opacity(0.10), lineWidth: 0.5))
                        .frame(width: 28, height: 28)
                        .shadow(color: .black.opacity(0.12), radius: 1.6, y: 0.6)
                        .position(x: center + CGFloat(index) * step, y: 14)
                }
            }
            .frame(width: width, height: 48)
            .contentShape(Rectangle())
            .motion(.hover, value: current)
            .onContinuousHover { phase in
                if case .active(let point) = phase { hover = scale.level(at: (point.x - inset) / span) }
                else { hover = nil }
            }
            .gesture(DragGesture(minimumDistance: 0)
                .updating($preview) { gesture, state, _ in
                    state = scale.level(at: (gesture.location.x - inset) / span)
                }
                .onEnded { gesture in
                    if let level = scale.level(at: (gesture.location.x - inset) / span) { select(level) }
                })
            .help((hover ?? current).map(effortName) ?? "Reasoning effort")
        }
        .frame(height: 48)
        .accessibilityRepresentation {
            if let only = scale.values.first, scale.values.count == 1 {
                Button(effortName(only)) { select(only) }
            } else {
                Slider(value: Binding(
                    get: { Double(scale.selected.flatMap { scale.values.firstIndex(of: $0) } ?? 0) },
                    set: { if scale.values.indices.contains(Int($0)) { select(scale.values[Int($0)]) } }
                ), in: 0...Double(max(1, scale.values.count - 1)), step: 1) {
                    Text("Reasoning effort")
                }
                .accessibilityValue(current.map(effortName) ?? "Not set")
            }
        }
    }
}

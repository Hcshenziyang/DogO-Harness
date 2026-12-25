import SwiftUI
import AppKit

/// 覆盖在面板分隔线上的透明拖拽手柄：视觉保持细线，命中区域更宽，拖过阈值自动收起。
struct PanelResizeHandle: View {
    let width: CGFloat
    let minimum: CGFloat
    let maximum: CGFloat
    let collapseBelow: CGFloat
    /// 左侧面板向右拖为增大（+1）；右侧面板向左拖为增大（-1）。
    let direction: CGFloat
    let label: String
    let onChange: (CGFloat) -> Void
    let onCommit: (CGFloat) -> Void
    let onCollapse: () -> Void
    let onReset: () -> Void

    @LocalState private var hover = false
    @LocalState private var dragging = false
    @LocalState private var collapsedThisDrag = false
    @LocalState private var dragStartWidth: CGFloat?
    @LocalState private var frame = DisplayUpdate()

    private var active: Bool { hover || dragging }

    var body: some View {
        Rectangle()
            .fill(Color.clear)
            .frame(width: 9)
            .frame(maxHeight: .infinity)
            .overlay {
                Rectangle()
                    .fill(active ? Color.clay.opacity(0.65) : Color.hairline)
                    .frame(width: active ? 2 : 1)
                    .frame(maxHeight: .infinity)
            }
            .motion(.hover, value: active)
            .contentShape(Rectangle())
            .ignoresSafeArea()
            .onHover { inside in
                hover = inside
                if inside {
                    NSCursor.resizeLeftRight.set()
                } else if !dragging {
                    NSCursor.arrow.set()
                }
            }
            .gesture(
                DragGesture(minimumDistance: 1, coordinateSpace: .global)
                    .onChanged { value in
                        if collapsedThisDrag { return }
                        if dragStartWidth == nil {
                            dragStartWidth = width
                            dragging = true
                            NSCursor.resizeLeftRight.set()
                        }
                        let base = dragStartWidth ?? width
                        let proposed = base + value.translation.width * direction
                        guard let next = DesktopLayout.resizeResult(
                            proposed: proposed,
                            minimumVisible: minimum,
                            collapseBelow: collapseBelow,
                            maximum: maximum
                        ) else {
                            collapsedThisDrag = true
                            dragStartWidth = nil
                            frame.cancel()
                            dragging = false
                            NSCursor.arrow.set()
                            onCollapse()
                            return
                        }
                        frame.submit { if next != width { onChange(next) } }
                    }
                    .onEnded { value in
                        defer {
                            dragStartWidth = nil
                            frame.cancel()
                            dragging = false
                            collapsedThisDrag = false
                        }
                        guard !collapsedThisDrag else {
                            NSCursor.arrow.set()
                            return
                        }
                        let proposed = (dragStartWidth ?? width) + value.translation.width * direction
                        if let final = DesktopLayout.resizeResult(proposed: proposed, minimumVisible: minimum,
                                                                  collapseBelow: collapseBelow, maximum: maximum) {
                            onCommit(final)
                        } else { onCollapse() }
                        if hover { NSCursor.resizeLeftRight.set() } else { NSCursor.arrow.set() }
                    }
            )
            .simultaneousGesture(
                TapGesture(count: 2).onEnded {
                    guard !collapsedThisDrag else { return }
                    dragStartWidth = nil
                    frame.cancel()
                    dragging = false
                    onReset()
                }
            )
            .accessibilityElement()
            .accessibilityLabel(label)
            .accessibilityValue("\(Int(width.rounded())) pt，双击恢复默认")
            .accessibilityHint("继续缩小到 \(Int(collapseBelow)) pt 以下会自动收起")
            .accessibilityAdjustableAction { adjustment in
                let step: CGFloat
                switch adjustment {
                case .increment: step = 16
                default: step = -16
                }
                let proposed = width + step * direction
                guard let next = DesktopLayout.resizeResult(
                    proposed: proposed,
                    minimumVisible: minimum,
                    collapseBelow: collapseBelow,
                    maximum: maximum
                ) else {
                    onCollapse()
                    return
                }
                onChange(next)
                onCommit(next)
            }
            .onDisappear {
                frame.cancel()
                NSCursor.arrow.set()
            }
    }
}

/// 同一帧内只执行最后一个请求。只在有工作时订阅，关闭窗口时也能主动取消。
@MainActor final class DisplayUpdate: NSObject {
    private var link: CADisplayLink?
    private var pending: (() -> Void)?

    func submit(_ action: @escaping () -> Void) {
        guard let screen = NSApp.keyWindow?.screen ?? NSScreen.main else { action(); return }
        pending = action
        guard link == nil else { return }
        link = screen.displayLink(target: self, selector: #selector(flush(_:)))
        link?.add(to: .main, forMode: .common)
    }

    @objc private func flush(_ sender: CADisplayLink) {
        guard sender === link else { return }
        let action = pending
        cancel()
        action?()
    }

    func cancel() {
        link?.invalidate()
        link = nil
        pending = nil
    }
}

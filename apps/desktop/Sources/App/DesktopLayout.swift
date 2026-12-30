import Foundation

/// 先给对话留出阅读空间。手动拖宽可达窗口的 72%，窗口过窄时临时收窄但不丢失偏好宽度。
struct DesktopLayout {
    static let sidebar: CGFloat = 256
    static let inspector: CGFloat = 440
    static let minimumSidebarWidth: CGFloat = 140
    static let sidebarCollapseThreshold: CGFloat = 120
    static let minimumInspectorWidth: CGFloat = 240
    static let inspectorCollapseThreshold: CGFloat = 200
    static let maximumWidthRatio: CGFloat = 0.72

    // 持久化宽度只限制绝对安全边界；实际可见宽度按窗口比例约束。
    static let sidebarLimits: ClosedRange<CGFloat> = 140...2400
    static let inspectorLimits: ClosedRange<CGFloat> = 240...2400
    static let minimumChat: CGFloat = 520
    // 并排时给两份紧凑输入框留足空间，优先缩小侧栏，保留用户原先拖出的宽度。
    static let minimumSplit: CGFloat = 820

    let width: CGFloat
    let wantsSidebar: Bool
    let inspecting: Bool
    let split: Bool
    private let requestedSidebar: CGFloat
    private let requestedInspector: CGFloat
    private let keepDocked: Bool

    init(
        width: CGFloat,
        wantsSidebar: Bool,
        inspecting: Bool,
        split: Bool = false,
        sidebarWidth: CGFloat = DesktopLayout.sidebar,
        inspectorWidth: CGFloat = DesktopLayout.inspector,
        keepDocked: Bool = false
    ) {
        self.width = width
        self.wantsSidebar = wantsSidebar
        self.inspecting = inspecting
        self.split = split
        self.requestedSidebar = Self.bounded(sidebarWidth, limits: Self.sidebarLimits)
        self.requestedInspector = Self.bounded(inspectorWidth, limits: Self.inspectorLimits)
        self.keepDocked = keepDocked
    }

    private var fitsRequested: Bool {
        width >= requestedSidebar + requestedInspector + minimumContent + 2
    }

    var fitsBoth: Bool { fitsRequested }
    private var minimumContent: CGFloat { split ? Self.minimumSplit : Self.minimumChat }
    var canShowSidebar: Bool { !split || width >= Self.minimumSplit + Self.minimumSidebarWidth + 1 }
    var showSidebar: Bool { wantsSidebar && canShowSidebar }
    var overlay: Bool {
        inspecting && !keepDocked && (showSidebar ? !fitsRequested : width < requestedInspector + minimumContent + 1)
    }

    var sidebarWidth: CGFloat {
        guard showSidebar else { return 0 }
        let inspectorReserve = inspecting && !overlay ? inspectorWidth + 1 : 0
        let ratioMaximum = width * Self.maximumWidthRatio
        let windowMaximum = max(Self.minimumSidebarWidth, width - inspectorReserve - (split ? Self.minimumSplit + 1 : 120))
        return min(requestedSidebar, min(ratioMaximum, windowMaximum))
    }

    var inspectorWidth: CGFloat {
        guard inspecting else { return 0 }
        let ratioMaximum = width * Self.maximumWidthRatio
        return min(requestedInspector, max(Self.minimumInspectorWidth, ratioMaximum))
    }

    var reserved: CGFloat { inspecting && !overlay ? inspectorWidth + 1 : 0 }
    var chatWidth: CGFloat { width - reserved - (showSidebar ? sidebarWidth + 1 : 0) }

    static func bounded(_ value: CGFloat, limits: ClosedRange<CGFloat>) -> CGFloat {
        min(max(value, limits.lowerBound), limits.upperBound)
    }

    static func sidebarMaximum(windowWidth: CGFloat, reservedInspector: CGFloat) -> CGFloat {
        // 始终保证能拖到至少一半；右侧停靠时拖拽过程中给聊天区留出 120pt，松手后按需转覆盖。
        let base = max(windowWidth * 0.5, windowWidth - reservedInspector - 120)
        return min(windowWidth * maximumWidthRatio, max(minimumSidebarWidth, base))
    }

    static func inspectorMaximum(windowWidth: CGFloat) -> CGFloat {
        min(windowWidth * maximumWidthRatio, max(minimumInspectorWidth, windowWidth - 120))
    }

    /// 返回 nil 表示小于收缩阈值，应立即关闭面板；否则钳制在最小可见宽度与最大值之间。
    static func resizeResult(proposed: CGFloat, minimumVisible: CGFloat, collapseBelow: CGFloat, maximum: CGFloat) -> CGFloat? {
        guard proposed >= collapseBelow else { return nil }
        let upper = max(minimumVisible, maximum)
        if proposed <= minimumVisible + 5 { return minimumVisible }
        if proposed >= upper - 5 { return upper }
        return proposed
    }

    static func storedWidth(key: String, fallback: CGFloat, limits: ClosedRange<CGFloat>) -> CGFloat {
        guard let number = UserDefaults.standard.object(forKey: key) as? NSNumber else { return fallback }
        return bounded(CGFloat(number.doubleValue), limits: limits)
    }

    static func saveWidth(_ value: CGFloat, key: String) {
        UserDefaults.standard.set(Double(value), forKey: key)
    }
}

struct TraceFocus: Hashable {
    let chat: Int
    let run: Int?
    var all: Self { Self(chat: chat, run: nil) }

    func run(in conversation: Int) -> Int? {
        chat == conversation ? run : nil
    }
}

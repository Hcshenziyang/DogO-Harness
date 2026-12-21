import Foundation

/// 先给对话留出阅读空间。缩放只改变可见性，不改用户主动选择的侧栏状态。
struct DesktopLayout {
    static let sidebar: CGFloat = 256
    static let inspector: CGFloat = 440
    static let minimumChat: CGFloat = 520
    let width: CGFloat
    let wantsSidebar: Bool
    let inspecting: Bool

    var fitsBoth: Bool { width >= Self.sidebar + Self.inspector + Self.minimumChat + 2 }
    var showSidebar: Bool { wantsSidebar }
    var overlay: Bool { inspecting && (wantsSidebar ? !fitsBoth : width < Self.inspector + Self.minimumChat + 1) }
    var reserved: CGFloat { inspecting && !overlay ? Self.inspector + 1 : 0 }
    var chatWidth: CGFloat { width - reserved - (showSidebar ? Self.sidebar + 1 : 0) }
}

struct TraceFocus: Hashable {
    let chat: Int
    let run: Int

    func run(in conversation: Int) -> Int? {
        chat == conversation ? run : nil
    }
}

import SwiftUI

/// 未编入终端插件时，检查器始终使用核心的后台进程页。
enum DesktopTerminal {
    static var available: Bool {
        #if DOGO_PLUGIN_TERMINAL
        ClientFeatures.isVisible(.terminal)
        #else
        false
        #endif
    }

    @ViewBuilder
    static func panel(project: Int?, onClose: @escaping () -> Void) -> some View {
        #if DOGO_PLUGIN_TERMINAL
        Terminals(project: project, embedded: true, onClose: onClose)
        #else
        EmptyView()
        #endif
    }
}

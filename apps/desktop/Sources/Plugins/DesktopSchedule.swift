import SwiftUI

/// 宿主保留检查器页签。计划编辑器由已编译插件贡献。
enum DesktopSchedule {
    static var available: Bool {
        #if DOGO_PLUGIN_SCHEDULER
        ClientFeatures.isVisible(.scheduler)
        #else
        false
        #endif
    }

    @ViewBuilder
    static func editor(chatID: Int, draft: ScheduleDraft) -> some View {
        #if DOGO_PLUGIN_SCHEDULER
        ConversationSchedule(chatID: chatID, draft: draft)
        #else
        EmptyView()
        #endif
    }
}

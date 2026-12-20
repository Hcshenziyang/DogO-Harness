import SwiftUI

/// 宿主提供的通用展示入口。具体预览组件由已编译插件贡献。
enum DesktopPreview {
    @ViewBuilder
    static func openHTML() -> some View {
        #if DOGO_PLUGIN_HTML_PREVIEW
        if ClientFeatures.isVisible(.htmlPreview) {
            OpenHTML()
                .buttonStyle(ToolbarIconStyle())
        }
        #endif
    }

    @ViewBuilder
    static func htmlButton(source: String) -> some View {
        #if DOGO_PLUGIN_HTML_PREVIEW
        if ClientFeatures.isVisible(.htmlPreview) {
            HTMLButton(source: source)
        }
        #endif
    }

    static func looksLikeHTML(_ source: String) -> Bool {
        let beginning = source.trimmingCharacters(in: .whitespacesAndNewlines).prefix(40).lowercased()
        return ["<!doctype html", "<html", "<body", "<div", "<main", "<style", "<section"]
            .contains(where: { beginning.hasPrefix($0) })
    }
}

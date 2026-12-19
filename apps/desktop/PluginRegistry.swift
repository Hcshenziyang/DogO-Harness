import Foundation

/// 桌面端编译期插件清单。业务功能仍由服务端能力查询决定是否展示。
enum PluginRegistry {
    static var compiled: [String] {
        var ids: [String] = []
        #if DOGO_PLUGIN_HTML_PREVIEW
        ids.append("html_preview")
        #endif
        #if DOGO_PLUGIN_USAGE
        ids.append("usage")
        #endif
        #if DOGO_PLUGIN_SCHEDULER
        ids.append("scheduler")
        #endif
        return ids
    }

    static func assemble(requested: [String]) throws -> [String] {
        var seen = Set<String>()
        for id in compiled {
            if !seen.insert(id).inserted {
                throw Problem(error: "插件标识重复：\(id)")
            }
        }
        var enabled: [String] = []
        for id in requested where !id.isEmpty {
            // 服务端可能启用仅含后台实现的插件；本端未编译时跳过界面装配。
            guard compiled.contains(id) else { continue }
            if enabled.contains(id) {
                throw Problem(error: "插件标识重复：\(id)")
            }
            enabled.append(id)
        }
        return enabled
    }
}

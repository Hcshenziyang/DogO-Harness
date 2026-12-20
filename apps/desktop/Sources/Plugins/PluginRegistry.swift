/// 只有已编译且服务端已挂载的插件才能提供界面。HTML 预览只需要本地组件。
enum PluginRegistry {
    static func visible(_ feature: ClientFeature, mounted: Set<String>) -> Bool {
        switch feature {
        case .htmlPreview:
            #if DOGO_PLUGIN_HTML_PREVIEW
            return true
            #else
            return false
            #endif
        case .changeReview:
            #if DOGO_PLUGIN_CHANGE_REVIEW
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .experience:
            #if DOGO_PLUGIN_EXPERIENCE
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .collaboration:
            #if DOGO_PLUGIN_COLLABORATION
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .delivery:
            #if DOGO_PLUGIN_DELIVERY
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .memory:
            #if DOGO_PLUGIN_MEMORY
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .terminal:
            #if DOGO_PLUGIN_TERMINAL
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .monitor:
            #if DOGO_PLUGIN_MONITOR
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .scheduler:
            #if DOGO_PLUGIN_SCHEDULER
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        case .usage:
            #if DOGO_PLUGIN_USAGE
            return mounted.contains(feature.rawValue)
            #else
            return false
            #endif
        }
    }
}

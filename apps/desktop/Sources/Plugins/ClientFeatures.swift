import Foundation

/// 与服务端共享的稳定功能标识。
enum ClientFeature: String, CaseIterable, Hashable, Codable {
    case htmlPreview = "html_preview"
    case usage
    case monitor
    case scheduler
    case terminal
    case memory
    case changeReview = "change_review"
    case experience
    case collaboration
    case delivery
}

enum ClientFeatures {
    static let all: Set<ClientFeature> = Set(ClientFeature.allCases)

    /// 查询失败或尚未取到服务端能力时，只保留核心界面。
    static let defaultVisible: Set<ClientFeature> = []

    private static var serverVisible: Set<ClientFeature> = defaultVisible
    private static var overrideVisible: Set<ClientFeature>?
    private static var overrideProjectPriority: Bool?

    static var visible: Set<ClientFeature> {
        if let overrideVisible { return overrideVisible }
        return serverVisible
    }

    /// 本地可展示项与服务端允许项取交集。未知标识忽略。
    static func applyServerFeatures(_ ids: [String]?, plugins: [String] = []) {
        guard let ids else {
            serverVisible = defaultVisible
            return
        }
        let mounted = Set(plugins)
        serverVisible = Set(ids.compactMap(ClientFeature.init(rawValue:)).filter {
            PluginRegistry.visible($0, mounted: mounted)
        })
    }

    static func isVisible(_ feature: ClientFeature) -> Bool {
        visible.contains(feature)
    }

    /// 项目优先级不是稳定功能标识，第一阶段作为额外的客户端隐藏项。
    static var projectPriorityVisible: Bool {
        if let overrideProjectPriority { return overrideProjectPriority }
        return false
    }

    struct DraftWorkflowDecision: Equatable {
        let useWorkflow: Bool
        let legacyConfirmation: Bool
    }

    /// 协作可见时恢复原流程选择；隐藏时旧协作草稿改为待确认的普通发送。
    static func draftWorkflow(savedWorkflow: Bool, legacyWorkflow: Bool?,
                              workflowSelection: Bool? = nil) -> DraftWorkflowDecision {
        let requested = savedWorkflow || legacyWorkflow == true || workflowSelection == true
        let enabled = isVisible(.collaboration)
        return DraftWorkflowDecision(useWorkflow: requested && enabled,
                                     legacyConfirmation: requested && !enabled)
    }

    static func configureForTesting(visible: Set<ClientFeature>?, projectPriority: Bool = false) {
        overrideVisible = visible
        overrideProjectPriority = projectPriority
    }

    static func resetForTesting() {
        overrideVisible = nil
        overrideProjectPriority = nil
        serverVisible = defaultVisible
    }
}

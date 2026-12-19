import Foundation

/// 两端共用的稳定功能标识。第二阶段会由服务端能力查询替换这里的本地可见集合。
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
        // 仅供自动化测试夹具显式恢复完整界面，不属于服务端或用户配置开关。
        if ProcessInfo.processInfo.environment["DOGO_CLIENT_FEATURE_FIXTURE"] == "full" {
            return all
        }
        return serverVisible
    }

    /// 本地可展示项与服务端允许项取交集。未知标识忽略。
    static func applyServerFeatures(_ ids: [String]?) {
        guard let ids else {
            serverVisible = defaultVisible
            return
        }
        serverVisible = Set(ids.compactMap(ClientFeature.init(rawValue:)))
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
        if legacyWorkflow == true || savedWorkflow {
            if isVisible(.collaboration) {
                return DraftWorkflowDecision(useWorkflow: true, legacyConfirmation: false)
            }
            return DraftWorkflowDecision(useWorkflow: false, legacyConfirmation: true)
        }
        return DraftWorkflowDecision(useWorkflow: isVisible(.collaboration) && workflowSelection == true,
                                     legacyConfirmation: false)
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

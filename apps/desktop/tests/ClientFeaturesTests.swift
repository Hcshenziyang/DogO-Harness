import Foundation

@main
struct ClientFeaturesTests {
    static func main() {
        let expected: Set<String> = [
            "html_preview", "usage", "monitor", "scheduler", "terminal",
            "memory", "change_review", "experience", "collaboration", "delivery"
        ]
        precondition(Set(ClientFeature.allCases.map(\.rawValue)) == expected)
        precondition(ClientFeature.allCases.count == expected.count)

        ClientFeatures.resetForTesting()
        precondition(ClientFeatures.defaultVisible.isEmpty)
        precondition(ClientFeatures.visible.isEmpty)
        precondition(!ClientFeatures.projectPriorityVisible)
        for feature in ClientFeature.allCases {
            precondition(!ClientFeatures.isVisible(feature))
        }
        ClientFeatures.applyServerFeatures(["delivery", "collaboration", "experience", "change_review", "usage", "scheduler", "monitor", "terminal", "unknown", "memory"])
        precondition(ClientFeatures.visible.isEmpty)
        ClientFeatures.applyServerFeatures(["delivery", "collaboration", "experience", "change_review", "usage", "scheduler", "monitor", "terminal", "memory", "html_preview"], plugins: ["delivery", "collaboration", "experience", "change_review", "usage", "scheduler", "monitor", "terminal", "memory"])
        var expectedPlugins = Set<ClientFeature>()
        #if DOGO_PLUGIN_CHANGE_REVIEW
        expectedPlugins.insert(.changeReview)
        #endif
        #if DOGO_PLUGIN_EXPERIENCE
        expectedPlugins.insert(.experience)
        #endif
        #if DOGO_PLUGIN_COLLABORATION
        expectedPlugins.insert(.collaboration)
        #endif
        #if DOGO_PLUGIN_DELIVERY
        expectedPlugins.insert(.delivery)
        #endif
        #if DOGO_PLUGIN_MEMORY
        expectedPlugins.insert(.memory)
        #endif
        #if DOGO_PLUGIN_TERMINAL
        expectedPlugins.insert(.terminal)
        #endif
        #if DOGO_PLUGIN_MONITOR
        expectedPlugins.insert(.monitor)
        #endif
        #if DOGO_PLUGIN_USAGE
        expectedPlugins.insert(.usage)
        #endif
        #if DOGO_PLUGIN_SCHEDULER
        expectedPlugins.insert(.scheduler)
        #endif
        #if DOGO_PLUGIN_HTML_PREVIEW
        expectedPlugins.insert(.htmlPreview)
        #endif
        precondition(ClientFeatures.visible == expectedPlugins)
        ClientFeatures.applyServerFeatures(nil)
        precondition(ClientFeatures.visible.isEmpty)

        ClientFeatures.configureForTesting(visible: ClientFeatures.all, projectPriority: false)
        precondition(ClientFeatures.visible == ClientFeatures.all)
        precondition(ClientFeature.allCases.allSatisfy(ClientFeatures.isVisible))
        precondition(!ClientFeatures.projectPriorityVisible)

        ClientFeatures.configureForTesting(visible: ClientFeatures.all, projectPriority: true)
        precondition(ClientFeatures.projectPriorityVisible)

        ClientFeatures.configureForTesting(visible: [.collaboration, .htmlPreview], projectPriority: false)
        precondition(ClientFeatures.isVisible(.collaboration))
        precondition(ClientFeatures.isVisible(.htmlPreview))
        precondition(!ClientFeatures.isVisible(.usage))
        precondition(!ClientFeatures.isVisible(.memory))
        precondition(ClientFeatures.draftWorkflow(savedWorkflow: false, legacyWorkflow: nil, workflowSelection: true)
            == ClientFeatures.DraftWorkflowDecision(useWorkflow: true, legacyConfirmation: false))
        precondition(ClientFeatures.draftWorkflow(savedWorkflow: true, legacyWorkflow: nil, workflowSelection: true)
            == ClientFeatures.DraftWorkflowDecision(useWorkflow: true, legacyConfirmation: false))
        precondition(ClientFeatures.draftWorkflow(savedWorkflow: false, legacyWorkflow: true, workflowSelection: true)
            == ClientFeatures.DraftWorkflowDecision(useWorkflow: true, legacyConfirmation: false))

        ClientFeatures.resetForTesting()
        precondition(ClientFeatures.visible.isEmpty)
        precondition(!ClientFeatures.projectPriorityVisible)
        precondition(ClientFeatures.draftWorkflow(savedWorkflow: true, legacyWorkflow: nil, workflowSelection: true)
            == ClientFeatures.DraftWorkflowDecision(useWorkflow: false, legacyConfirmation: true))
        precondition(ClientFeatures.draftWorkflow(savedWorkflow: false, legacyWorkflow: nil, workflowSelection: true)
            == ClientFeatures.DraftWorkflowDecision(useWorkflow: false, legacyConfirmation: true))
        precondition(ClientFeatures.draftWorkflow(savedWorkflow: false, legacyWorkflow: nil, workflowSelection: false)
            == ClientFeatures.DraftWorkflowDecision(useWorkflow: false, legacyConfirmation: false))
        precondition(ClientFeatures.draftWorkflow(savedWorkflow: false, legacyWorkflow: true, workflowSelection: true)
            == ClientFeatures.DraftWorkflowDecision(useWorkflow: false, legacyConfirmation: true))
        print("PASS centralized client features default hidden, legacy drafts and test fixture override")
    }
}
